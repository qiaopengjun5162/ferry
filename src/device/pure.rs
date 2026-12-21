//! 纯 Rust 后端：`mtp-rs` + `nusb`，不碰系统里的 libmtp。
//!
//! 为什么要有这一份：libmtp 那条路每台机器都得先 `brew install libmtp`，而且它会
//! 自己往 stderr 打英文日志，关不掉。换掉之后 `cargo build` 一条命令就够，输出也
//! 干净了。
//!
//! 和 `libmtp.rs` 一样，这里也**不信「接口说成功」**：传完要列目录确认文件在、再
//! 逐字节读回来算哈希。两次都过才算成功——原因是实测见过 MTP 说成功、目录里也查
//! 得到名字、读回却是 0 字节，拔线重插文件根本不在。
//!
//! `mtp-rs` 是 async 的，而这个 trait 是同步的（上层是命令行，不需要并发）。桥接用
//! `pollster::block_on`，每个方法体包一层 async 块，不引入运行时。

use super::attach::{Candidate, OpenPlan, PlanError, plan_scan};
use super::{
    BackHasher, MusicDevice, NoteBuffer, Readback, StorageFacts, UsbId, VS_LEDGER, VS_LOCAL,
    describe_usb, garmin_rank, hash_local_file, is_named_folder, judge_readback,
    pick_storage_index, running_conflict_hint, should_delete, wanted_set,
};
use crate::activity::model::ActivityPushReport;
use crate::folder::TargetFolder;
use crate::model::{
    DeviceInfo, FolderContents, RemoteSong, StoredTrack, UploadReport, VerifiedUpload, VerifyReport,
};
use crate::tag;
use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use futures::Stream;
use futures::stream::try_unfold;
use mtp_rs::mtp::{MtpDevice, Storage, StorageType};
use mtp_rs::{ByteRange, NewObjectInfo, ObjectHandle};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::ops::ControlFlow;
use std::pin::Pin;

/// 分块大小。和 CLI 那边一致：太小 USB 来回次数多，太大了占内存。
const CHUNK: usize = 256 * 1024;

/// 打开 MTP 会话和每次 USB 传输的超时。`mtp-rs` 默认 30 秒，表卡住时太难等；
/// 256KB 一块的传输 8 秒足够，失败时更快提示重插。
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// 只对立刻返回的 `Disconnected` 重试一次；`Timeout` 往往要等超时且重试救不回来。
const OPEN_ATTEMPTS: usize = 2;
const OPEN_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(200);
/// 手表切到 MTP（`091e:50a1`）有时要几秒；最多等 5 秒，每 250ms 重新枚举。
const GARMIN_READY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const GARMIN_READY_POLL: std::time::Duration = std::time::Duration::from_millis(250);

type ByteStream = Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>>;

pub struct PureDevice;

impl MusicDevice for PureDevice {
    fn info(&self) -> Result<DeviceInfo> {
        pollster::block_on(async {
            let device = open_device()?;
            let di = device.device_info();

            let name = if di.model.trim().is_empty() {
                "Garmin 手表".to_string()
            } else {
                di.model.clone()
            };
            // 序列号用于账本分片：每台手表一个独立账本，互不干扰。
            // 拿不到时用型号名兜底（极少数固件不暴露 serial），保证账本仍可用。
            let serial = if di.serial_number.trim().is_empty() {
                name.clone()
            } else {
                di.serial_number.clone()
            };

            let storages = device.storages().await.map_err(|e| anyhow!(describe(&e)))?;
            let storage = pick_storage(&storages)?;
            let si = storage.info();
            let (total, free) = (si.total_capacity, si.free_space);

            let mut folders = Vec::new();
            for folder in TargetFolder::ALL {
                let tracks = match child_folder(storage, None, folder.dir_name()).await? {
                    Some(handle) => storage
                        .list_objects(Some(handle))
                        .await
                        .map_err(|e| anyhow!(describe(&e)))?
                        .into_iter()
                        .filter(|o| o.is_file())
                        .map(|o| StoredTrack {
                            name: o.filename,
                            size: o.size,
                        })
                        .collect(),
                    None => Vec::new(),
                };
                folders.push(FolderContents { folder, tracks });
            }

            Ok(DeviceInfo {
                name,
                serial,
                total,
                free,
                folders,
            })
        })
    }

    fn upload(
        &self,
        items: &[RemoteSong],
        folder: TargetFolder,
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<UploadReport> {
        pollster::block_on(async {
            let device = open_device()?;
            let storages = device.storages().await.map_err(|e| anyhow!(describe(&e)))?;
            let storage = pick_storage(&storages)?;

            // 目标目录不存在就建。ID 拿到后离开借用块，后面反复用它。
            let parent = ensure_folder(storage, None, folder.dir_name())
                .await
                .with_context(|| format!("无法创建 {} 文件夹", folder.dir_name()))?;

            let mut report = UploadReport::default();
            // 传成功的：(名字, 实际发出去那份的哈希, 设备句柄, 原始文件指纹)
            let mut sent_ok: Vec<(String, [u8; 32], ObjectHandle, [u8; 32])> =
                Vec::with_capacity(items.len());
            const MAX_NOTES: usize = 8;
            let mut notes = NoteBuffer::new(MAX_NOTES);
            let total = items.len();

            for (idx, item) in items.iter().enumerate() {
                on_progress(idx + 1, total, &item.remote_name);

                // 播客/有声书：复制一份并写入 genre 标签（佳明靠它分类）；
                // 无损格式：转成 MP3。音乐目录里佳明原生支持的格式直接用原文件。
                let staged = tag::stage(item, folder);
                if let Some(note) = &staged.note {
                    notes.add(note.clone());
                }

                // 基准哈希 = 实际发出去的这份文件的哈希。不能用 item.fingerprint：
                // 播客打过 genre 标签后内容变了，读回要和「真正发出去的字节」比。
                let (file, size, local_hash) = match open_staged(&staged.path) {
                    Ok(v) => v,
                    Err(why) => {
                        report.fail_once(&item.remote_name, why);
                        continue;
                    }
                };

                // 空进度回调：它要求 Send，而 on_progress 是 &mut dyn FnMut 不满足。
                // 逐首的进度在进入循环时已经报过了，字节级进度命令行不需要。
                let info = NewObjectInfo::file(item.remote_name.clone(), size);
                match storage
                    .upload_with_progress(Some(parent), info, file_stream(file), |_p| {
                        ControlFlow::Continue(())
                    })
                    .await
                {
                    Ok(handle) => {
                        report.ok += 1;
                        sent_ok.push((
                            item.remote_name.clone(),
                            local_hash,
                            handle,
                            item.fingerprint,
                        ));
                    }
                    Err(e) => {
                        // 传一半失败时设备上可能留下半截对象，顺手清掉，别让它堆在表里。
                        if let Some(partial) = e.partial {
                            let _ = storage.delete(partial).await;
                        }
                        report.fail_once(&item.remote_name, describe(&e.source));
                    }
                }
            }

            // 逐首读回校验：先确认名字还在目录里，再逐字节比哈希。
            // 两道关都过才算真进去——MTP 的成功回执不算数（实测有幽灵条目）。
            let present: HashSet<String> = storage
                .list_objects(Some(parent))
                .await
                .map_err(|e| anyhow!(describe(&e)))?
                .into_iter()
                .filter(|o| o.is_file())
                .map(|o| o.filename.to_lowercase())
                .collect();

            for (name, local_hash, handle, original_fp) in sent_ok {
                if !present.contains(&name.to_lowercase()) {
                    report.missing.push(name);
                    continue;
                }

                match judge_readback(VS_LOCAL, &local_hash, readback_hash(storage, handle).await) {
                    Readback::Match => {
                        report.verified.push(VerifiedUpload {
                            name,
                            fingerprint: original_fp,
                            content_hash: local_hash,
                        });
                    }
                    Readback::Mismatch(why) => report.mismatch.push((name, why)),
                    // 读回不出来就不能说送进去了：单独算一档「没验上」，
                    // 既不算成功，也不塞进「提示」里让人以为只是少了个校验。
                    Readback::Unreadable(why) => report.unverified.push((name, why)),
                }
            }

            report.notes = notes.finish();

            Ok(report)
        })
    }

    fn remove(&self, folder: TargetFolder, names: &[String]) -> Result<usize> {
        if names.is_empty() {
            return Ok(0);
        }
        pollster::block_on(async {
            let device = open_device()?;
            let storages = device.storages().await.map_err(|e| anyhow!(describe(&e)))?;
            let storage = pick_storage(&storages)?;

            let want = wanted_set(names);
            let Some(dir) = child_folder(storage, None, folder.dir_name()).await? else {
                return Ok(0);
            };

            let mut removed = 0usize;
            for obj in storage
                .list_objects(Some(dir))
                .await
                .map_err(|e| anyhow!(describe(&e)))?
            {
                if should_delete(&obj.filename, obj.is_file(), &want)
                    && storage.delete(obj.handle).await.is_ok()
                {
                    removed += 1;
                }
            }
            Ok(removed)
        })
    }

    fn verify(
        &self,
        targets: &[(String, [u8; 32])],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<VerifyReport> {
        pollster::block_on(async {
            let device = open_device()?;
            let storages = device.storages().await.map_err(|e| anyhow!(describe(&e)))?;
            let storage = pick_storage(&storages)?;

            // 三个媒体目录里的文件按「小写名 -> 句柄」建索引。
            // 用小写做 key：账本名字和手表显示的大小写偶尔会有出入。
            let mut on_watch: std::collections::HashMap<String, ObjectHandle> =
                std::collections::HashMap::new();
            for folder in TargetFolder::ALL {
                if let Some(handle) = child_folder(storage, None, folder.dir_name()).await? {
                    for obj in storage
                        .list_objects(Some(handle))
                        .await
                        .map_err(|e| anyhow!(describe(&e)))?
                    {
                        if obj.is_file() {
                            on_watch.insert(obj.filename.to_lowercase(), obj.handle);
                        }
                    }
                }
            }

            let mut report = VerifyReport {
                expected: targets.len(),
                ..Default::default()
            };
            let total = targets.len();
            for (idx, (name, expected_hash)) in targets.iter().enumerate() {
                on_progress(idx + 1, total, name);

                let Some(&handle) = on_watch.get(&name.to_lowercase()) else {
                    report.missing.push(name.clone());
                    continue;
                };

                match judge_readback(
                    VS_LEDGER,
                    expected_hash,
                    readback_hash(storage, handle).await,
                ) {
                    Readback::Match => report.ok += 1,
                    Readback::Mismatch(why) => report.corrupt.push((name.clone(), why)),
                    Readback::Unreadable(why) => report.unreadable.push((name.clone(), why)),
                }
            }

            Ok(report)
        })
    }

    fn push_activities(
        &self,
        files: &[std::path::PathBuf],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<ActivityPushReport> {
        push_to_data_folder(files, ACTIVITY_DIR_NAMES, "Activity", on_progress)
    }

    fn push_workouts(
        &self,
        files: &[std::path::PathBuf],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<ActivityPushReport> {
        push_to_data_folder(files, WORKOUT_DIR_NAMES, "Workouts", on_progress)
    }
}

/// 活动记录和训练计划走同一条写入通道，只有目标目录不同。
/// 写完全部走 readback_hash 逐字节核对——不信「接口说成功」（见文件头注释）。
fn push_to_data_folder(
    files: &[std::path::PathBuf],
    names: &[&str],
    create_as: &str,
    on_progress: &mut dyn FnMut(usize, usize, &str),
) -> Result<ActivityPushReport> {
    pollster::block_on(async {
        let device = open_device()?;
        let storages = device.storages().await.map_err(|e| anyhow!(describe(&e)))?;
        let storage = pick_storage(&storages)?;
        let (folder_handle, folder_label) = ensure_data_folder(storage, names, create_as).await?;

        let mut report = ActivityPushReport {
            folder: folder_label.clone(),
            ..Default::default()
        };
        report.notes.push(format!(
            "文件已写进 {folder_label}，拔线后重启手表才会重新索引"
        ));

        for (idx, path) in files.iter().enumerate() {
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => {
                    report.fail_once(&path.display().to_string(), "文件名不是合法 UTF-8");
                    continue;
                }
            };
            on_progress(idx + 1, files.len(), &name);

            let (file, size, local_hash) = match open_staged(path) {
                Ok(v) => v,
                Err(why) => {
                    report.fail_once(&name, why);
                    continue;
                }
            };

            let info = NewObjectInfo::file(name.clone(), size);
            match storage
                .upload_with_progress(Some(folder_handle), info, file_stream(file), |_p| {
                    ControlFlow::Continue(())
                })
                .await
            {
                Ok(handle) => {
                    match judge_readback(
                        VS_LOCAL,
                        &local_hash,
                        readback_hash(storage, handle).await,
                    ) {
                        Readback::Match => report.ok += 1,
                        Readback::Mismatch(_) => {
                            report.fail_once(&name, "读回内容和本地不一致");
                        }
                        Readback::Unreadable(e) => {
                            // 读回通道不可用时只确认「文件在」，不谎报校验通过
                            report.ok += 1;
                            report
                                .notes
                                .push(format!("{name} 已写入，但没能读回校验：{e}"));
                        }
                    }
                }
                Err(e) => {
                    if let Some(partial) = e.partial {
                        let _ = storage.delete(partial).await;
                    }
                    report.fail_once(&name, describe(&e.source));
                }
            }
        }

        Ok(report)
    })
}

/// 打开手表。接了好几台 MTP 设备时靠 `device::find_garmin` 认出手表，别把歌传进手机。
fn open_device() -> Result<MtpDevice> {
    let deadline = std::time::Instant::now() + GARMIN_READY_WAIT;
    let mut waiting_garmin = false;
    loop {
        let time_left = std::time::Instant::now() < deadline;
        let devices = match MtpDevice::list_devices() {
            Ok(d) => d,
            Err(_) if waiting_garmin && time_left => {
                std::thread::sleep(GARMIN_READY_POLL);
                continue;
            }
            Err(e) => return Err(e).context("读不到 USB 上的设备列表"),
        };

        let ids: Vec<UsbId> = devices
            .iter()
            .map(|d| UsbId {
                vendor_id: d.vendor_id,
                product_id: d.product_id,
                vendor: d.manufacturer.as_deref(),
                product: d.product.as_deref(),
            })
            .collect();
        let scan: Vec<Candidate> = devices
            .iter()
            .zip(&ids)
            .map(|(d, id)| Candidate {
                garmin_rank: garmin_rank(id),
                product_id: d.product_id,
                endpoint_guess_only: matches!(
                    d.match_reason,
                    mtp_rs::MtpMatchReason::OpenedDescriptorScan
                ),
            })
            .collect();

        let plan = match plan_scan(&scan, waiting_garmin, time_left) {
            Ok(plan) => plan,
            Err(PlanError::NoDevice | PlanError::Ambiguous) => {
                return Err(anyhow!(
                    "{}{}",
                    no_watch_error(&ids),
                    running_conflict_hint()
                ));
            }
        };
        match plan {
            OpenPlan::WaitGarminMode => {
                waiting_garmin = true;
                std::thread::sleep(GARMIN_READY_POLL);
            }
            OpenPlan::GarminModeNotReady {
                vendor_id,
                product_id,
            } => {
                // `091e:0003` 是 Garmin USB 模式，不是 MTP。mtp-rs 按端点布局兜底
                // 会把它误当成 MTP，`OpenSession` 一直等到超时；libmtp 的 Garmin
                // 真机日志里 MTP 模式是 `091e:50a1` + interface 字符串 "MTP"。
                anyhow::bail!(
                    "电脑看到手表还在 Garmin USB 模式（{:04x}:{:04x}），MTP 还没就绪，打不开。\n\
                     如果手表屏幕上显示的是 MTP，拔掉数据线等 2 秒再插紧；\
                     否则请在手表上把 USB 模式设为「MTP / 媒体传输」。",
                    vendor_id,
                    product_id
                );
            }
            OpenPlan::Open(idx) => {
                let pick = &devices[idx];
                let opened = open_with_retry(
                    || {
                        pollster::block_on(async {
                            match open_by(pick.serial_number.as_deref(), pick.location_id) {
                                OpenBy::Serial(s) => {
                                    MtpDevice::builder()
                                        .timeout(OPEN_TIMEOUT)
                                        .open_by_serial(s)
                                        .await
                                }
                                OpenBy::Location(l) => {
                                    MtpDevice::builder()
                                        .timeout(OPEN_TIMEOUT)
                                        .open_by_location(l)
                                        .await
                                }
                            }
                        })
                    },
                    || std::thread::sleep(OPEN_RETRY_DELAY),
                );
                return opened.map_err(|e| anyhow!("{}{}", describe(&e), running_conflict_hint()));
            }
        }
    }
}

/// 没找到可打开的手表时给用户的提示；认不出手表时把看到的设备列出来。
fn no_watch_error(ids: &[UsbId<'_>]) -> anyhow::Error {
    let extra = describe_usb(ids).unwrap_or_default();
    anyhow!("没连上手表。请确认：数据线已连、手表处于 MTP 模式（如果屏幕弹「允许」就点它）{extra}")
}

/// 只对瞬时断开重试一次；没设备、被占用、权限拒绝、超时再试也一样，直接报。
fn should_retry_open(e: &mtp_rs::Error) -> bool {
    matches!(e, mtp_rs::Error::Disconnected)
}

/// 有上限地重试打开 MTP 会话：每次失败后先 `wait` 再试；用尽后把最后一次
/// 错误原样交回去，不吞掉原因。
fn open_with_retry<T>(
    mut attempt_open: impl FnMut() -> std::result::Result<T, mtp_rs::Error>,
    mut wait: impl FnMut(),
) -> std::result::Result<T, mtp_rs::Error> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        match attempt_open() {
            Ok(device) => return Ok(device),
            Err(e) if should_retry_open(&e) && attempt < OPEN_ATTEMPTS => wait(),
            Err(e) => return Err(e),
        }
    }
}

/// 打开设备的入口：有序列号就按序列号认，没有（或只有空白）就按 USB 位置认。
/// 有些固件会报一个全是空格的序列号，按它开会失败，所以空白要当成「没报」。
#[derive(Debug, PartialEq, Eq)]
enum OpenBy<'a> {
    Serial(&'a str),
    Location(u64),
}

fn open_by(serial: Option<&str>, location: u64) -> OpenBy<'_> {
    match serial {
        Some(s) if !s.trim().is_empty() => OpenBy::Serial(s),
        _ => OpenBy::Location(location),
    }
}

/// 选一个最合适的存储。规矩在 `device::pick_storage_index`，和 `libmtp` 共用一份。
fn pick_storage(storages: &[Storage]) -> Result<&Storage> {
    let facts: Vec<StorageFacts> = storages
        .iter()
        .map(|s| {
            let si = s.info();
            StorageFacts {
                writable: si.is_writable,
                ram_like: matches!(
                    si.storage_type,
                    StorageType::FixedRam | StorageType::RemovableRam
                ),
                free: si.free_space,
            }
        })
        .collect();
    let idx = pick_storage_index(&facts).context("手表没有可用的存储空间")?;
    Ok(&storages[idx])
}

/// 在某个目录下按名字找子目录（大小写不敏感）。`None` 表示存储根目录。
async fn child_folder(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
) -> Result<Option<ObjectHandle>> {
    let objs = storage
        .list_objects(parent)
        .await
        .map_err(|e| anyhow!(describe(&e)))?;
    Ok(objs
        .into_iter()
        .find(|o| is_named_folder(o.is_folder(), &o.filename, name))
        .map(|o| o.handle))
}

/// 找子目录，没有就建。
async fn ensure_folder(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
) -> Result<ObjectHandle> {
    if let Some(h) = child_folder(storage, parent, name).await? {
        return Ok(h);
    }
    storage
        .create_folder(parent, name)
        .await
        .map_err(|e| anyhow!(describe(&e)))
}

/// 找手表的运动记录目录。
///
/// 不同固件摆的位置不一样：有的是 `GARMIN/Activity`，有的直接在根目录。
/// 先认现成的，实在没有才创建，避免把文件丢进一个手表根本不看的地方。
async fn ensure_data_folder(
    storage: &Storage,
    names: &[&str],
    create_as: &str,
) -> Result<(ObjectHandle, String)> {
    if let Some(gid) = child_folder(storage, None, "GARMIN").await? {
        for name in names {
            if let Some(id) = child_folder(storage, Some(gid), name).await? {
                return Ok((id, format!("GARMIN/{name}")));
            }
        }
        let id = storage
            .create_folder(Some(gid), create_as)
            .await
            .map_err(|e| anyhow!("无法在 GARMIN 下创建 {create_as} 目录: {}", describe(&e)))?;
        return Ok((id, format!("GARMIN/{create_as}")));
    }

    for name in names {
        if let Some(id) = child_folder(storage, None, name).await? {
            return Ok((id, name.to_string()));
        }
    }
    let id = storage
        .create_folder(None, create_as)
        .await
        .map_err(|e| anyhow!("无法创建 {create_as} 目录: {}", describe(&e)))?;
    Ok((id, create_as.into()))
}

/// 佳明官方 profile 里 workout 文件类型的 `Directory=Workouts`。
/// 别名按固件大小写差异多列几个，找不到才创建 Workouts。
const ACTIVITY_DIR_NAMES: &[&str] = &["Activity", "Activities", "ACTIVITY"];
const WORKOUT_DIR_NAMES: &[&str] = &["Workouts", "Workout", "WORKOUTS"];

/// 把本地文件读成一个字节流，交给 `mtp-rs` 分块发出去。
/// 分块读是为了不把整首歌读进内存——有声书动辄几百兆。
fn file_stream(file: File) -> ByteStream {
    Box::pin(try_unfold(file, |mut f| async move {
        let mut buf = vec![0u8; CHUNK];
        match f.read(&mut buf) {
            Ok(0) => Ok(None),
            Ok(n) => {
                buf.truncate(n);
                Ok(Some((Bytes::from(buf), f)))
            }
            // 本地读文件失败就是 io 错误，原样抛给上传那一层
            Err(e) => Err(e),
        }
    }))
}

/// 按句柄把文件流式读回，算 SHA-256。
/// 读回 0 字节视为异常（别把空文件当成一致），错误以字符串返回供上层降级处理。
async fn readback_hash(
    storage: &Storage,
    handle: ObjectHandle,
) -> std::result::Result<[u8; 32], String> {
    let mut dl = storage
        .download(handle, ByteRange::Full)
        .await
        .map_err(|e| describe(&e))?;
    let mut hasher = BackHasher::new();
    while let Some(item) = dl.next_chunk().await {
        match item {
            Ok(chunk) => hasher.feed(&chunk),
            Err(e) => return Err(describe(&e)),
        }
    }
    hasher.finish()
}

/// 打开要发送的本地文件，顺便拿到大小和内容哈希。
///
/// 原来这三件事在 `upload` 和 `push_activities` 里各写一遍、各带三个错误分支
/// （哈希读不出来 / stat 失败 / 打不开），六个分支六句大同小异的话，各自还有
/// 一句 `fail += 1` —— 少写一句就是「数字涨了但没有原因」。
/// 收成一处之后只有一种说法，调用方只管记账。
fn open_staged(path: &std::path::Path) -> std::result::Result<(File, u64, [u8; 32]), String> {
    let hash = hash_local_file(path).ok_or_else(|| "读取本地文件失败".to_string())?;
    let file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
    let size = file
        .metadata()
        .map_err(|e| format!("读取本地文件失败: {e}"))?
        .len();
    Ok((file, size, hash))
}

/// 把库里的错误翻成人话。命令行上看到 `Timeout` 这种词没有意义——
/// 需要知道的是「去关掉哪个程序」或者「线没插好」。
fn describe(e: &mtp_rs::Error) -> String {
    match e {
        mtp_rs::Error::NoDevice => {
            "没找到手表。请确认：数据线已连、手表处于 MTP 模式、屏幕上点了允许".into()
        }
        mtp_rs::Error::ExclusiveAccess => {
            "手表被别的程序占着。关掉佳明 Express、访达窗口或 Android File Transfer 再试".into()
        }
        mtp_rs::Error::PermissionDenied => "系统不允许访问这个 USB 设备（权限问题）".into(),
        mtp_rs::Error::Timeout => "手表没回应。先解锁屏幕；还不行就拔掉数据线重插".into(),
        mtp_rs::Error::Disconnected => "手表断开了，拔掉数据线重插".into(),
        mtp_rs::Error::StorageFull => "手表空间不够了".into(),
        mtp_rs::Error::AccessDenied => "手表拒绝了这次写入（存储可能是只读的）".into(),
        mtp_rs::Error::Unsupported => "这块手表不支持这个操作".into(),
        mtp_rs::Error::NameTooLong { units } => {
            format!("文件名太长（{units} 个字符，上限 254）")
        }
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use mtp_rs::virtual_device::{
        VirtualDeviceConfig, VirtualStorageConfig, register_virtual_device,
        unregister_virtual_device,
    };
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard};
    use std::time::Duration;

    /// mtp-rs 的设备注册表是整进程共享的。两个假手表测试同时跑，
    /// `list_devices()` 会同时看到两台，「挑出手表」那一步就可能挑到别人家的表。
    /// 所以这一组排队执行。锁被毒化也照跑——一个测试失败不该拖垮其余。
    static ONE_WATCH: Mutex<()> = Mutex::new(());

    fn watch_lock() -> MutexGuard<'static, ()> {
        ONE_WATCH.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// USB 上真插着一块表就别跑：这些测试会真的往设备里写文件。
    /// （`find_garmin` 按厂商号优先，真表会排在假表前面被挑中。）
    fn real_watch_attached() -> bool {
        let attached = MtpDevice::list_devices()
            .map(|list| {
                list.iter()
                    .any(|d| d.vendor_id == crate::device::GARMIN_VID)
            })
            .unwrap_or(false);
        if attached {
            eprintln!("跳过：USB 上接着真手表，不拿它当测试靶子");
        }
        attached
    }

    static NEXT_WATCH: AtomicUsize = AtomicUsize::new(0);

    /// 一台假手表：拿本地临时目录当存储，注册进 mtp-rs 的设备表。
    /// 这样 `open_device()` 走的还是那条真路径——列设备、认厂商、按序列号打开——
    /// 只是线的那头不是金属，是文件系统。
    struct FakeWatch {
        root: tempfile::TempDir,
        serial: String,
        location: u64,
    }

    impl FakeWatch {
        fn new() -> Self {
            Self::prepared(|_| {})
        }

        /// `prepare` 在设备注册**之前**跑。假手表启动时按目录内容建对象树，
        /// 注册完再往磁盘上塞东西它是看不见的（目录监听这里关着）。
        /// 三个媒体目录先建好，`prepare` 里可以直接往里放文件——要覆盖某条规矩
        /// （比如根上躺着一个叫 Music 的**文件**）就在 `prepare` 里先删掉它。
        fn prepared(prepare: impl FnOnce(&Path)) -> Self {
            let root = tempfile::tempdir().unwrap();
            for name in TargetFolder::ALL {
                std::fs::create_dir_all(root.path().join(name.dir_name())).unwrap();
            }
            prepare(root.path());
            let serial = format!(
                "ferry-test-{}-{}",
                std::process::id(),
                NEXT_WATCH.fetch_add(1, Ordering::Relaxed)
            );
            let config = VirtualDeviceConfig {
                // `find_garmin` 认厂商名，所以这里得叫 Garmin
                manufacturer: "Garmin".into(),
                model: "Forerunner 265".into(),
                serial: serial.clone(),
                storages: vec![VirtualStorageConfig {
                    description: "Internal Storage".into(),
                    capacity: 4 * 1024 * 1024 * 1024,
                    backing_dir: root.path().to_path_buf(),
                    read_only: false,
                }],
                watch_backing_dirs: false,
                event_poll_interval: Duration::ZERO,
                ..Default::default()
            };
            let info = register_virtual_device(&config);
            Self {
                root,
                serial,
                location: info.location_id,
            }
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.root.path().join(rel)
        }
    }

    impl Drop for FakeWatch {
        fn drop(&mut self) {
            unregister_virtual_device(self.location);
        }
    }

    /// 在本地造一首歌，指纹按内容算（和真跑时一样）。
    fn 造首歌(dir: &Path, name: &str, bytes: &[u8]) -> RemoteSong {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        RemoteSong {
            path,
            local_name: name.into(),
            remote_name: name.into(),
            size: bytes.len() as u64,
            ext: "mp3".into(),
            fingerprint: hash_local_file(&dir.join(name)).unwrap(),
        }
    }

    #[test]
    fn 每种错误都说人话且指出去哪解决() {
        // 命令行用户看到的是这一句，不是 `Timeout` 那个词。
        assert!(describe(&mtp_rs::Error::Timeout).contains("重插"));
        assert!(describe(&mtp_rs::Error::ExclusiveAccess).contains("Express"));
        assert!(describe(&mtp_rs::Error::NoDevice).contains("MTP"));
        assert!(describe(&mtp_rs::Error::StorageFull).contains("空间"));
        assert!(describe(&mtp_rs::Error::Disconnected).contains("线"));
        assert!(describe(&mtp_rs::Error::Disconnected).contains("重插"));
        assert!(describe(&mtp_rs::Error::AccessDenied).contains("只读"));
        assert!(describe(&mtp_rs::Error::PermissionDenied).contains("USB"));
        assert!(describe(&mtp_rs::Error::Unsupported).contains("不支持"));
        let too_long = describe(&mtp_rs::Error::NameTooLong { units: 300 });
        // 库里自带的那句英文里也写着 300 / 254，所以只查关键词分不出
        // 「我们的翻译」和「库的原文」——得钉住整句。
        assert_eq!(too_long, "文件名太长（300 个字符，上限 254）");
        // 没单独归类的也得原样说清，不能变成空字符串
        assert_eq!(
            describe(&mtp_rs::Error::Cancelled),
            mtp_rs::Error::Cancelled.to_string()
        );
    }

    #[test]
    fn 只有瞬时断开才重试() {
        assert!(should_retry_open(&mtp_rs::Error::Disconnected));
        assert!(!should_retry_open(&mtp_rs::Error::Timeout));
        assert!(!should_retry_open(&mtp_rs::Error::NoDevice));
        assert!(!should_retry_open(&mtp_rs::Error::ExclusiveAccess));
        assert!(!should_retry_open(&mtp_rs::Error::PermissionDenied));
    }

    #[test]
    fn 瞬时断开重试后能打开() {
        let mut calls = 0;
        let mut waits = 0;
        let result: std::result::Result<u8, mtp_rs::Error> = open_with_retry(
            || {
                calls += 1;
                if calls < OPEN_ATTEMPTS {
                    Err(mtp_rs::Error::Disconnected)
                } else {
                    Ok(42)
                }
            },
            || waits += 1,
        );
        assert_eq!(result.unwrap(), 42);
        assert_eq!(calls, OPEN_ATTEMPTS);
        assert_eq!(waits, OPEN_ATTEMPTS - 1);
    }

    #[test]
    fn 重试用尽后把最后一次错误交回去() {
        let mut calls = 0;
        let mut waits = 0;
        let result: std::result::Result<u8, mtp_rs::Error> = open_with_retry(
            || {
                calls += 1;
                Err(mtp_rs::Error::Disconnected)
            },
            || waits += 1,
        );
        assert_eq!(calls, OPEN_ATTEMPTS);
        assert_eq!(waits, OPEN_ATTEMPTS - 1);
        assert!(matches!(result, Err(mtp_rs::Error::Disconnected)));
    }

    #[test]
    fn 超时和非瞬时错误一次都不重试() {
        fn attempt_once(open: fn() -> mtp_rs::Error) -> (usize, usize, bool) {
            let mut calls = 0;
            let mut waits = 0;
            let result: std::result::Result<u8, mtp_rs::Error> = open_with_retry(
                || {
                    calls += 1;
                    Err(open())
                },
                || waits += 1,
            );
            (calls, waits, result.is_err())
        }
        assert_eq!(attempt_once(|| mtp_rs::Error::Timeout), (1, 0, true));
        assert_eq!(attempt_once(|| mtp_rs::Error::NoDevice), (1, 0, true));
        assert_eq!(
            attempt_once(|| mtp_rs::Error::ExclusiveAccess),
            (1, 0, true)
        );
    }

    fn usb<'a>(vid: u16, pid: u16, vendor: Option<&'a str>, product: Option<&'a str>) -> UsbId<'a> {
        UsbId {
            vendor_id: vid,
            product_id: pid,
            vendor,
            product,
        }
    }

    #[test]
    fn 手机排在前面也还是挑手表() {
        // 认得出就按认出来的来，不管它排第几个。
        let ids = [
            usb(0x04e8, 0x6860, Some("Samsung"), Some("Galaxy S21")),
            usb(0x091e, 0x0003, Some("Garmin"), Some("Forerunner 955")),
        ];
        let idx =
            crate::device::attach::pick_index(crate::device::find_garmin(&ids), ids.len()).unwrap();
        assert_eq!(idx, 1);
    }

    #[test]
    fn 认不出厂商但只有一台设备就用它() {
        assert_eq!(crate::device::attach::pick_index(None, 1).unwrap(), 0);
    }

    #[test]
    fn 两台以上又认不出厂商就报错别猜() {
        // 猜错的代价是把歌传进手机存储，所以宁可报错。
        let ids = [
            usb(0x04e8, 0x6860, Some("Samsung"), Some("Galaxy S21")),
            usb(0x18d1, 0x4ee1, Some("Google"), Some("Pixel 7")),
        ];
        assert_eq!(
            crate::device::attach::pick_index(None, 2),
            Err(PlanError::Ambiguous)
        );
        let err = no_watch_error(&ids).to_string();
        assert!(err.contains("没连上手表"), "{err}");
        assert!(
            err.contains("Galaxy S21") && err.contains("Pixel 7"),
            "要把看到的设备列出来，才知道自己插的是啥：{err}"
        );
    }

    #[test]
    fn 一台也没插时不念设备清单() {
        assert_eq!(
            crate::device::attach::pick_index(None, 0),
            Err(PlanError::NoDevice)
        );
        let err = no_watch_error(&[]).to_string();
        assert!(err.contains("MTP"), "{err}");
        assert!(
            !err.contains("USB 上有这些设备"),
            "什么都没插就别列一串空话：{err}"
        );
    }

    #[test]
    fn 有序列号按序列号开没有就按位置开() {
        assert_eq!(open_by(Some("3AB123456"), 7), OpenBy::Serial("3AB123456"));
        assert_eq!(
            open_by(Some("   "), 7),
            OpenBy::Location(7),
            "只有空白的序列号等于没报，按它开必失败"
        );
        assert_eq!(open_by(None, 7), OpenBy::Location(7));
    }

    #[test]
    fn 读回逐块累积后按整份文件算哈希() {
        let mut h = BackHasher::new();
        h.feed(b"hello, ");
        h.feed(b"ferry");
        // 参考值由 `printf 'hello, ferry' | shasum -a 256` 独立算出
        assert_eq!(
            hex::encode(h.finish().unwrap()),
            "3e14e5abf208c0f2d3a707f8c598d76e68b4dbb05a960992888dd57002abce80"
        );
    }

    #[test]
    fn 一块都没读到算没验上不算空文件一致() {
        let err = BackHasher::new().finish().unwrap_err();
        assert!(err.contains("0 字节"), "{err}");
    }

    #[test]
    fn 读回比对分成对上对不上和读不到() {
        let a = [1u8; 32];
        let b = [2u8; 32];

        assert_eq!(judge_readback(VS_LOCAL, &a, Ok(a)), Readback::Match);

        match judge_readback(VS_LOCAL, &a, Ok(b)) {
            Readback::Mismatch(msg) => {
                // 用字面量，不用那个常量：常量被改成空串时这句才会红
                assert!(msg.starts_with("读回内容与本地不一致"), "{msg}");
                assert!(msg.contains(&hex::encode(a)), "要带本地那份：{msg}");
                assert!(msg.contains(&hex::encode(b)), "也要带手表那份：{msg}");
            }
            other => panic!("内容不一致要单独成一档：{other:?}"),
        }

        // 验账本的时候说法不一样：用户要知道是「账本记的和表上的不符」
        match judge_readback(VS_LEDGER, &a, Ok(b)) {
            Readback::Mismatch(msg) => {
                assert!(msg.starts_with("内容与账本记录不符"), "{msg}");
            }
            other => panic!("{other:?}"),
        }

        assert_eq!(
            judge_readback(VS_LOCAL, &a, Err("读回 0 字节".into())),
            Readback::Unreadable("读回 0 字节".into()),
            "读不到就是读不到，不能变成「对不上」"
        );
    }

    #[test]
    fn 打不开的本地文件要说清是哪个环节() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("没了.mp3");
        let why = open_staged(&missing).unwrap_err();
        assert!(why.contains("读取本地文件失败"), "{why}");

        // 正常文件：打开、大小、哈希一次给全
        let ok = dir.path().join("有.mp3");
        std::fs::write(&ok, [4u8; 33]).unwrap();
        let (file, size, hash) = open_staged(&ok).unwrap();
        assert_eq!(size, 33);
        assert_eq!(hash, hash_local_file(&ok).unwrap());
        assert_eq!(file.metadata().unwrap().len(), 33, "拿到的句柄就是这份文件");
    }

    #[test]
    fn 只删文件且名字在清单里() {
        // 账本记的 `晴天.MP3` 和手表上的 `晴天.mp3` 是同一个文件。
        let want = wanted_set(&["晴天.MP3".to_string()]);
        assert!(should_delete("晴天.mp3", true, &want));
        assert!(!should_delete("晴天.mp3", false, &want), "同名目录不能碰");
        assert!(!should_delete("晴天.flac", true, &want), "不在清单里就不动");
    }

    #[test]
    fn 提示最多留八条多出来的并成一句() {
        let mut full = NoteBuffer::new(8);
        for i in 1..=8 {
            full.add(format!("第 {i} 条"));
        }
        assert_eq!(full.finish().len(), 8, "正好八条时不该多出省略句");

        let mut over = NoteBuffer::new(8);
        for i in 1..=10 {
            over.add(format!("第 {i} 条"));
        }
        let out = over.finish();
        assert_eq!(out.len(), 9);
        assert_eq!(out[7], "第 8 条", "留下的是前八条");
        assert_eq!(out[8], "另有 2 首有类似提示，已省略");
    }

    // ---- 以下是走完整 MTP 协议的端到端测试（对手是上面那台假手表）----
    // 这些才是真正会「静默出错」的地方：接口说成功、目录里也有名字，
    // 但读回来是空的。单测测不了，只能拿一台会说谎的表来试。

    #[test]
    fn 上传一首之后手表上真的有这个文件() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let watch = FakeWatch::new();
        let local = tempfile::tempdir().unwrap();
        let song = 造首歌(local.path(), "晴天.mp3", &[7u8; 4096]);

        let mut calls = Vec::new();
        let report = PureDevice
            .upload(
                std::slice::from_ref(&song),
                TargetFolder::Music,
                &mut |i, n, name| {
                    calls.push((i, n, name.to_string()));
                },
            )
            .expect("上传不该整批失败");

        assert_eq!(
            calls,
            vec![(1, 1, "晴天.mp3".to_string())],
            "进度要报第几首、共几首"
        );
        assert_eq!(report.ok, 1);
        assert_eq!(report.fail, 0, "{:?}", report.failed);
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.verified.len(), 1, "读回校验通过才算数：{report:?}");
        assert_eq!(
            report.verified[0].fingerprint, song.fingerprint,
            "账本记原始文件指纹"
        );
        assert_eq!(
            report.verified[0].content_hash, song.fingerprint,
            "音乐目录原样传，发出去的字节就是原文件"
        );

        // 线的那头是本地目录，所以能直接看字节对不对
        assert_eq!(
            std::fs::read(watch.path("Music/晴天.mp3")).unwrap(),
            [7u8; 4096]
        );

        // 再从设备读一遍目录：名字、大小都得对上
        let info = PureDevice.info().unwrap();
        assert_eq!(info.name, "Forerunner 265");
        assert_eq!(info.serial, watch.serial);
        assert_eq!(info.all_tracks(), 1);
        assert_eq!(info.track_count(TargetFolder::Music), 1);
        assert_eq!(info.tracks(TargetFolder::Music)[0].name, "晴天.mp3");
        assert_eq!(info.tracks(TargetFolder::Music)[0].size, 4096);
        assert_eq!(info.track_count(TargetFolder::Podcasts), 0);
    }

    #[test]
    fn 删掉清单里的文件其余不动() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        // 同名目录要预先建好：假手表只在启动时扫一遍目录
        let watch = FakeWatch::prepared(|root| {
            std::fs::create_dir_all(root.join("Music/c.mp3")).unwrap();
        });
        let local = tempfile::tempdir().unwrap();
        let a = 造首歌(local.path(), "a.mp3", &[1u8; 128]);
        let b = 造首歌(local.path(), "b.mp3", &[2u8; 128]);
        PureDevice
            .upload(&[a, b], TargetFolder::Music, &mut |_, _, _| {})
            .unwrap();

        let removed = PureDevice
            .remove(
                TargetFolder::Music,
                &["A.MP3".to_string(), "c.mp3".to_string()],
            )
            .unwrap();
        assert_eq!(
            removed, 1,
            "只该删 a.mp3：c.mp3 是目录，A.MP3 是同一个文件的大小写变体"
        );
        assert!(!watch.path("Music/a.mp3").exists());
        assert!(watch.path("Music/b.mp3").exists(), "不在清单里的不许动");
        assert!(watch.path("Music/c.mp3").is_dir(), "同名目录不许碰");

        assert_eq!(
            PureDevice
                .remove(TargetFolder::Music, &["a.mp3".into()])
                .unwrap(),
            0,
            "已经删过的不要再数一遍"
        );
        assert_eq!(
            PureDevice.remove(TargetFolder::Music, &[]).unwrap(),
            0,
            "空清单直接返回，连表都不用连"
        );
    }

    #[test]
    fn 巡检能分出好的坏的丢的和读不回来的() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let good = vec![3u8; 512];
        // 必须绑到具名变量上：`FakeWatch` 的 Drop 会注销设备，
        // 临时值当场就没了（`let _ = ...` 也一样，得用 `_watch`）。
        let _watch = FakeWatch::prepared(|root| {
            std::fs::write(root.join("Music/good.mp3"), &good).unwrap();
            std::fs::write(root.join("Music/corrupt.mp3"), [4u8; 512]).unwrap();
            // 0 字节的对象：MTP 说它成功传过，读回却什么都没读到
            std::fs::write(root.join("Music/empty.mp3"), b"").unwrap();
        });
        let local = tempfile::tempdir().unwrap();
        let good_fp = 造首歌(local.path(), "good.mp3", &good).fingerprint;

        let targets = vec![
            ("good.mp3".to_string(), good_fp),
            ("corrupt.mp3".to_string(), [9u8; 32]),
            ("gone.mp3".to_string(), [8u8; 32]),
            ("empty.mp3".to_string(), [7u8; 32]),
        ];
        let report = {
            let mut calls = Vec::new();
            let report = PureDevice
                .verify(&targets, &mut |i, n, name| {
                    calls.push((i, n, name.to_string()));
                })
                .unwrap();
            assert_eq!(
                calls,
                vec![
                    (1, 4, "good.mp3".to_string()),
                    (2, 4, "corrupt.mp3".to_string()),
                    (3, 4, "gone.mp3".to_string()),
                    (4, 4, "empty.mp3".to_string()),
                ],
                "巡检进度要按顺序报第几个、一共几个"
            );
            report
        };

        assert_eq!(report.expected, 4, "账本里有几条就说几条");
        assert_eq!(report.ok, 1, "只有 good.mp3 是对的");
        assert_eq!(report.corrupt.len(), 1, "{:?}", report.corrupt);
        assert_eq!(report.corrupt[0].0, "corrupt.mp3");
        assert!(
            report.corrupt[0].1.contains("账本"),
            "要说清是哪边和哪边不符：{}",
            report.corrupt[0].1
        );
        assert_eq!(report.missing, vec!["gone.mp3".to_string()]);
        assert_eq!(report.unreadable.len(), 1, "{:?}", report.unreadable);
        assert!(
            report.unreadable[0].1.contains("0 字节"),
            "读回 0 字节要单独说，不能混成不干净：{:?}",
            report.unreadable
        );
        assert!(!report.is_clean(), "有丢的就不能说干净");
    }

    #[test]
    fn 读回校验不了时只说文件在不说验过了() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let _watch = FakeWatch::new();
        let local = tempfile::tempdir().unwrap();
        // 0 字节的活动文件：设备会收下，但读回一个字节都没有，
        // 这时候只能说「写进去了」，不能说「校验通过」。
        let fit = local.path().join("空.fit");
        std::fs::write(&fit, b"").unwrap();

        let report = PureDevice
            .push_activities(&[fit], &mut |_, _, _| {})
            .unwrap();

        assert_eq!(report.ok, 1, "文件确实写进去了，这一档算成功");
        assert_eq!(report.fail, 0, "{:?}", report.failed);
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("没能读回校验") && n.contains("空.fit")),
            "必须明说是没验上，不能让人以为验过了：{:?}",
            report.notes
        );
    }

    #[test]
    fn 活动文件写进已有的活动目录而不是再建一个() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let watch = FakeWatch::prepared(|root| {
            std::fs::create_dir_all(root.join("GARMIN/Activities")).unwrap();
        });
        let local = tempfile::tempdir().unwrap();
        let fit = local.path().join("2026-11-30.fit");
        std::fs::write(&fit, [9u8; 64]).unwrap();

        let mut calls = Vec::new();
        let report = PureDevice
            .push_activities(&[fit], &mut |i, n, name| {
                calls.push((i, n, name.to_string()));
            })
            .unwrap();

        assert_eq!(calls, vec![(1, 1, "2026-11-30.fit".to_string())]);
        assert_eq!(
            report.folder, "GARMIN/Activities",
            "已有的目录要认，别再建个新的"
        );
        assert_eq!(report.ok, 1);
        assert_eq!(report.fail, 0, "{:?}", report.failed);
        assert_eq!(
            std::fs::read(watch.path("GARMIN/Activities/2026-11-30.fit")).unwrap(),
            [9u8; 64]
        );
        assert!(
            report.notes.iter().any(|n| n.contains("重启")),
            "得告诉用户拔线后要重启才看得到：{:?}",
            report.notes
        );
    }

    #[test]
    fn 没有活动目录时在根上建一个() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let watch = FakeWatch::new(); // 没有 GARMIN 目录，也没有 Activity
        let local = tempfile::tempdir().unwrap();
        let fit = local.path().join("a.fit");
        std::fs::write(&fit, [5u8; 16]).unwrap();

        let report = PureDevice
            .push_activities(&[fit], &mut |_, _, _| {})
            .unwrap();

        assert_eq!(report.folder, "Activity", "没有 GARMIN 就建在根目录");
        assert_eq!(report.ok, 1);
        assert_eq!(
            std::fs::read(watch.path("Activity/a.fit")).unwrap(),
            [5u8; 16]
        );
    }

    #[test]
    fn 同名文件不能当成目录用() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        // 根目录躺着一条叫 Music 的**文件**。`is_folder() && 名字对得上` 里的
        // `&&` 一旦写成 `||`，它就会被当成 Music 目录，后面那步列目录直接报错。
        let _watch = FakeWatch::prepared(|root| {
            std::fs::remove_dir_all(root.join("Music")).unwrap();
            std::fs::write(root.join("Music"), b"not a folder").unwrap();
        });
        let info = PureDevice
            .info()
            .expect("列表里混个同名文件不该让整台表读不了");
        assert_eq!(info.track_count(TargetFolder::Music), 0);
    }

    #[test]
    fn 文件名不是合法utf8时逐个报错而不是整批放弃() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let _watch = FakeWatch::new();
        let local = tempfile::tempdir().unwrap();
        let good = local.path().join("ok.fit");
        std::fs::write(&good, [1u8; 8]).unwrap();

        #[cfg(unix)]
        let bad = {
            use std::os::unix::ffi::OsStrExt;
            // 不用真造这个文件：非 UTF-8 的名字 APFS 根本写不进去，
            // 而这段判据在碰磁盘之前就把它拦下来了。
            let name = std::ffi::OsStr::from_bytes(b"\xff\xfe.fit");
            local.path().join(name)
        };
        #[cfg(not(unix))]
        let bad = local.path().join("什么.fit");

        let report = PureDevice
            .push_activities(&[bad, good], &mut |_, _, _| {})
            .unwrap();

        assert_eq!(report.fail, 1, "{:?}", report.failed);
        assert!(
            report.failed[0].1.contains("UTF-8"),
            "要说清是文件名的问题：{:?}",
            report.failed
        );
        assert_eq!(report.ok, 1, "后面那个好的照样要传");
    }

    #[test]
    fn 本地文件不见了要说读取失败而不是零字节() {
        let _guard = watch_lock();
        if real_watch_attached() {
            return;
        }
        let _watch = FakeWatch::new();
        let local = tempfile::tempdir().unwrap();
        let gone = local.path().join("已经删了.fit");

        let report = PureDevice
            .push_activities(&[gone], &mut |_, _, _| {})
            .unwrap();

        assert_eq!(report.fail, 1, "{:?}", report.failed);
        assert!(
            report.failed[0].1.contains("读取本地文件失败"),
            "{:?}",
            report.failed
        );
        assert_eq!(report.ok, 0);
    }

    /// 把流里的东西全部收回来，顺便数一下分了几块。
    fn drain(stream: ByteStream) -> (Vec<u8>, Vec<usize>) {
        let mut got = Vec::new();
        let mut sizes = Vec::new();
        pollster::block_on(async {
            let mut s = stream;
            while let Some(item) = s.next().await {
                let chunk = item.expect("本地读文件不该失败");
                sizes.push(chunk.len());
                got.extend_from_slice(&chunk);
            }
        });
        (got, sizes)
    }

    #[test]
    fn 文件流按块吐且一个字节不少() {
        // 2 整块 + 一个尾巴：验证切块位置对，且最后那块没丢。
        let data: Vec<u8> = (0..CHUNK * 2 + 123).map(|i| (i % 251) as u8).collect();
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        tmp.write_all(&data).unwrap();
        tmp.flush().unwrap();

        let (got, sizes) = drain(file_stream(File::open(tmp.path()).unwrap()));

        assert_eq!(got, data, "吐出来的字节要和文件一模一样");
        assert_eq!(sizes.len(), 3, "2 整块 + 1 个尾巴，块数不对说明切分有问题");
        assert_eq!(sizes[0], CHUNK);
        assert_eq!(sizes[1], CHUNK);
        assert_eq!(sizes[2], 123);
    }

    #[test]
    fn 空文件只结束不吐空块() {
        // 上传空文件设备会拒，但流本身必须干净收尾——不能先吐一个 0 字节块
        // 让上层以为传了东西。
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let (got, sizes) = drain(file_stream(File::open(tmp.path()).unwrap()));
        assert!(got.is_empty());
        assert!(sizes.is_empty(), "空文件不该产生任何块：{sizes:?}");
    }

    #[test]
    fn 只有一块的文件不会多发一次空块() {
        // 边界：正好一份数据。reader 第二次读返回 0，流要就此结束。
        let data: Vec<u8> = vec![7u8; 4096];
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        tmp.write_all(&data).unwrap();
        tmp.flush().unwrap();

        let (got, sizes) = drain(file_stream(File::open(tmp.path()).unwrap()));
        assert_eq!(got, data);
        assert_eq!(sizes, vec![4096]);
    }
}
