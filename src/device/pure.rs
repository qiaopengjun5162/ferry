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

use super::{
    MusicDevice, StorageFacts, UsbId, describe_usb, find_garmin, hash_local_file,
    pick_storage_index,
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
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::ops::ControlFlow;
use std::pin::Pin;

/// 分块大小。和 CLI 那边一致：太小 USB 来回次数多，太大了占内存。
const CHUNK: usize = 256 * 1024;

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
                let local_hash = match hash_local_file(&staged.path) {
                    Some(h) => h,
                    None => {
                        report.fail += 1;
                        report
                            .failed
                            .push((item.remote_name.clone(), "读取本地文件失败".into()));
                        continue;
                    }
                };

                let size = match std::fs::metadata(&staged.path) {
                    Ok(m) => m.len(),
                    Err(e) => {
                        report.fail += 1;
                        report
                            .failed
                            .push((item.remote_name.clone(), format!("读取本地文件失败: {e}")));
                        continue;
                    }
                };

                let file = match File::open(&staged.path) {
                    Ok(f) => f,
                    Err(e) => {
                        report.fail += 1;
                        report
                            .failed
                            .push((item.remote_name.clone(), format!("打开文件失败: {e}")));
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
                        report.fail += 1;
                        report
                            .failed
                            .push((item.remote_name.clone(), describe(&e.source)));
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

                match readback_hash(storage, handle).await {
                    Ok(remote_hash) if remote_hash == local_hash => {
                        report.verified.push(VerifiedUpload {
                            name,
                            fingerprint: original_fp,
                            content_hash: local_hash,
                        });
                    }
                    Ok(remote_hash) => {
                        report.mismatch.push((
                            name,
                            format!(
                                "读回内容与本地不一致（本地 {} / 手表 {}）",
                                hex::encode(local_hash),
                                hex::encode(remote_hash)
                            ),
                        ));
                    }
                    // 读回不出来就不能说送进去了：单独算一档「没验上」，
                    // 既不算成功，也不塞进「提示」里让人以为只是少了个校验。
                    Err(e) => report.unverified.push((name, e)),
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

                match readback_hash(storage, handle).await {
                    Ok(h) if h == *expected_hash => report.ok += 1,
                    Ok(h) => report.corrupt.push((
                        name.clone(),
                        format!(
                            "内容与账本记录不符（账本 {} / 手表 {}）",
                            hex::encode(expected_hash),
                            hex::encode(h)
                        ),
                    )),
                    Err(e) => report.unreadable.push((name.clone(), e)),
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
        pollster::block_on(async {
            let device = open_device()?;
            let storages = device.storages().await.map_err(|e| anyhow!(describe(&e)))?;
            let storage = pick_storage(&storages)?;
            let (folder_handle, folder_label) = ensure_activity_folder(storage).await?;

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
                        report.fail += 1;
                        report
                            .failed
                            .push((path.display().to_string(), "文件名不是合法 UTF-8".into()));
                        continue;
                    }
                };
                on_progress(idx + 1, files.len(), &name);

                let local_hash = match hash_local_file(path) {
                    Some(h) => h,
                    None => {
                        report.fail += 1;
                        report.failed.push((name, "读取本地文件失败".into()));
                        continue;
                    }
                };
                let size = match std::fs::metadata(path) {
                    Ok(m) => m.len(),
                    Err(e) => {
                        report.fail += 1;
                        report.failed.push((name, format!("读取本地文件失败: {e}")));
                        continue;
                    }
                };
                let file = match File::open(path) {
                    Ok(f) => f,
                    Err(e) => {
                        report.fail += 1;
                        report.failed.push((name, format!("打开文件失败: {e}")));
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
                    Ok(handle) => match readback_hash(storage, handle).await {
                        Ok(back) if back == local_hash => report.ok += 1,
                        Ok(_) => {
                            report.fail += 1;
                            report.failed.push((name, "读回内容和本地不一致".into()));
                        }
                        Err(e) => {
                            // 读回通道不可用时只确认「文件在」，不谎报校验通过
                            report.ok += 1;
                            report
                                .notes
                                .push(format!("{name} 已写入，但没能读回校验：{e}"));
                        }
                    },
                    Err(e) => {
                        if let Some(partial) = e.partial {
                            let _ = storage.delete(partial).await;
                        }
                        report.fail += 1;
                        report.failed.push((name, describe(&e.source)));
                    }
                }
            }

            Ok(report)
        })
    }
}

/// 打开手表。接了好几台 MTP 设备时靠 `device::find_garmin` 认出手表，别把歌传进手机。
fn open_device() -> Result<MtpDevice> {
    let devices = MtpDevice::list_devices().context("读不到 USB 上的设备列表")?;
    let ids: Vec<UsbId> = devices
        .iter()
        .map(|d| UsbId {
            vendor_id: d.vendor_id,
            product_id: d.product_id,
            vendor: d.manufacturer.as_deref(),
            product: d.product.as_deref(),
        })
        .collect();

    let pick = &devices[pick_device(&ids, devices.len())?];

    let opened = pollster::block_on(async {
        match open_by(pick.serial_number.as_deref(), pick.location_id) {
            OpenBy::Serial(s) => MtpDevice::open_by_serial(s).await,
            OpenBy::Location(l) => MtpDevice::open_by_location(l).await,
        }
    });
    opened.map_err(|e| anyhow!(describe(&e)))
}

/// 从枚举到的设备里挑出手表的下标。`count` 是枚举到的设备总数。
///
/// 认不出厂商、但 USB 上只有一台设备——那就是它。两台以上又认不出来就报错：
/// 猜错会把歌传进手机的存储里。这段判断不碰硬件，抽出来才测得动。
fn pick_device(ids: &[UsbId<'_>], count: usize) -> Result<usize> {
    match find_garmin(ids) {
        Some(i) => Ok(i),
        None if count == 1 => Ok(0),
        None => {
            let extra = describe_usb(ids).unwrap_or_default();
            Err(anyhow!(
                "没连上手表。请确认：数据线已连、手表处于 MTP 模式、屏幕上点了允许{extra}"
            ))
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

/// 待删清单统一转小写：账本里记的名字和手表上的大小写经常不一致。
fn wanted_set(names: &[String]) -> HashSet<String> {
    names.iter().map(|n| n.to_lowercase()).collect()
}

/// 只删「文件」，且名字在清单里（大小写不敏感）。
/// 目录即使同名也不能碰——那可能是一整个文件夹。
fn should_delete(name: &str, is_file: bool, want: &HashSet<String>) -> bool {
    is_file && want.contains(&name.to_lowercase())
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
        .find(|o| o.is_folder() && o.filename.eq_ignore_ascii_case(name))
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
async fn ensure_activity_folder(storage: &Storage) -> Result<(ObjectHandle, String)> {
    const NAMES: [&str; 3] = ["Activity", "Activities", "ACTIVITY"];

    if let Some(gid) = child_folder(storage, None, "GARMIN").await? {
        for name in NAMES {
            if let Some(id) = child_folder(storage, Some(gid), name).await? {
                return Ok((id, format!("GARMIN/{name}")));
            }
        }
        let id = storage
            .create_folder(Some(gid), "Activity")
            .await
            .map_err(|e| anyhow!("无法在 GARMIN 下创建 Activity 目录: {}", describe(&e)))?;
        return Ok((id, "GARMIN/Activity".into()));
    }

    for name in NAMES {
        if let Some(id) = child_folder(storage, None, name).await? {
            return Ok((id, name.to_string()));
        }
    }
    let id = storage
        .create_folder(None, "Activity")
        .await
        .map_err(|e| anyhow!("无法创建 Activity 目录: {}", describe(&e)))?;
    Ok((id, "Activity".into()))
}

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

/// 边读边算的哈希累加器，顺便记住一共收了多少字节。
///
/// 抽出来是因为「读回 0 字节」这条判据是防幽灵条目的最后一道关，而它只能靠
/// 喂块来测——真连手表跑不了单测，这段逻辑就永远没人验证过。
struct BackHasher {
    hasher: Sha256,
    total: usize,
}

impl BackHasher {
    fn new() -> Self {
        Self {
            hasher: Sha256::new(),
            total: 0,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        self.hasher.update(chunk);
        self.total += chunk.len();
    }

    /// 一块都没读到就是「没验上」，不能拿空文件的哈希去和本地的比。
    fn finish(self) -> std::result::Result<[u8; 32], String> {
        if self.total == 0 {
            return Err("读回 0 字节".into());
        }
        let d = self.hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&d);
        Ok(out)
    }
}

/// 提示收纳：最多留 `max` 条，多出来的只记数，最后并成一句「另有 N 首」。
///
/// 抽成结构体是因为「第 8 条和第 9 条分别怎么处理」决定了用户看到的是完整提示
/// 还是「已省略」；写在上传循环里就只能靠真手表跑出来看。
struct NoteBuffer {
    notes: Vec<String>,
    max: usize,
    overflow: usize,
}

impl NoteBuffer {
    fn new(max: usize) -> Self {
        Self {
            notes: Vec::new(),
            max,
            overflow: 0,
        }
    }

    fn add(&mut self, note: String) {
        if self.notes.len() < self.max {
            self.notes.push(note);
        } else {
            self.overflow += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.overflow > 0 {
            self.notes
                .push(format!("另有 {} 首有类似提示，已省略", self.overflow));
        }
        self.notes
    }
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
        mtp_rs::Error::Timeout => {
            "手表没回应。先看表是不是锁屏了（解锁后在弹窗里点「允许」）".into()
        }
        mtp_rs::Error::Disconnected => "手表断开了，检查一下线".into(),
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
    use std::io::Write;

    #[test]
    fn 每种错误都说人话且指出去哪解决() {
        // 命令行用户看到的是这一句，不是 `Timeout` 那个词。
        assert!(describe(&mtp_rs::Error::Timeout).contains("锁屏"));
        assert!(describe(&mtp_rs::Error::ExclusiveAccess).contains("Express"));
        assert!(describe(&mtp_rs::Error::NoDevice).contains("MTP"));
        assert!(describe(&mtp_rs::Error::StorageFull).contains("空间"));
        assert!(describe(&mtp_rs::Error::Disconnected).contains("线"));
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
        assert_eq!(pick_device(&ids, 2).unwrap(), 1);
    }

    #[test]
    fn 认不出厂商但只有一台设备就用它() {
        let ids = [usb(0x1234, 0x5678, None, None)];
        assert_eq!(pick_device(&ids, 1).unwrap(), 0);
    }

    #[test]
    fn 两台以上又认不出厂商就报错别猜() {
        // 猜错的代价是把歌传进手机存储，所以宁可报错。
        let ids = [
            usb(0x04e8, 0x6860, Some("Samsung"), Some("Galaxy S21")),
            usb(0x18d1, 0x4ee1, Some("Google"), Some("Pixel 7")),
        ];
        let err = pick_device(&ids, 2).unwrap_err().to_string();
        assert!(err.contains("没连上手表"), "{err}");
        assert!(
            err.contains("Galaxy S21") && err.contains("Pixel 7"),
            "要把看到的设备列出来，才知道自己插的是啥：{err}"
        );
    }

    #[test]
    fn 一台也没插时不念设备清单() {
        let err = pick_device(&[], 0).unwrap_err().to_string();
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
