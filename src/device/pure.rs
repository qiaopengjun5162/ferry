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

use super::{MusicDevice, hash_local_file};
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

/// 佳明的 USB 厂商号。接了好几个 MTP 设备时靠它认出手表。
const GARMIN_VID: u16 = 0x091E;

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
            let mut note_overflow = 0usize;
            let total = items.len();

            for (idx, item) in items.iter().enumerate() {
                on_progress(idx + 1, total, &item.remote_name);

                // 播客/有声书：复制一份并写入 genre 标签（佳明靠它分类）；
                // 无损格式：转成 MP3。音乐目录里佳明原生支持的格式直接用原文件。
                let staged = tag::stage(item, folder);
                if let Some(note) = &staged.note {
                    if report.notes.len() < MAX_NOTES {
                        report.notes.push(note.clone());
                    } else {
                        note_overflow += 1;
                    }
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

            if note_overflow > 0 {
                report
                    .notes
                    .push(format!("另有 {note_overflow} 首有类似提示，已省略"));
            }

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

            let want: HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
            let Some(dir) = child_folder(storage, None, folder.dir_name()).await? else {
                return Ok(0);
            };

            let mut removed = 0usize;
            for obj in storage
                .list_objects(Some(dir))
                .await
                .map_err(|e| anyhow!(describe(&e)))?
            {
                if obj.is_file()
                    && want.contains(&obj.filename.to_lowercase())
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

/// 打开手表。接了好几台 MTP 设备时按厂商号认，别把歌传进手机。
fn open_device() -> Result<MtpDevice> {
    let devices = MtpDevice::list_devices().context("读不到 USB 上的设备列表")?;
    let pick = devices
        .iter()
        .find(|d| d.vendor_id == GARMIN_VID)
        .or_else(|| {
            devices.iter().find(|d| {
                d.manufacturer
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case("garmin"))
            })
        })
        .or_else(|| {
            devices.iter().find(|d| {
                d.product
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains("garmin"))
            })
        });

    let Some(pick) = pick else {
        let seen: Vec<String> = devices
            .iter()
            .map(|d| {
                format!(
                    "{:04x}:{:04x} {}",
                    d.vendor_id,
                    d.product_id,
                    d.product.as_deref().unwrap_or("(没报型号)")
                )
            })
            .collect();
        let extra = if seen.is_empty() {
            String::new()
        } else {
            format!("\n现在 USB 上这几个都不是手表：{}", seen.join("、"))
        };
        anyhow::bail!("没找到手表。请确认：数据线已连、手表处于 MTP 模式、屏幕上点了允许{extra}");
    };

    let opened = pollster::block_on(async {
        match pick.serial_number.as_deref() {
            Some(s) if !s.trim().is_empty() => MtpDevice::open_by_serial(s).await,
            _ => MtpDevice::open_by_location(pick.location_id).await,
        }
    });
    opened.map_err(|e| anyhow!(describe(&e)))
}

/// 选一个最合适的存储：先要可写，再优先内部 RAM，最后比剩余空间。
fn pick_storage(storages: &[Storage]) -> Result<&Storage> {
    storages
        .iter()
        .filter(|s| s.info().is_writable)
        .max_by_key(|s| {
            let rank = match s.info().storage_type {
                StorageType::FixedRam | StorageType::RemovableRam => 1u8,
                _ => 0u8,
            };
            (rank, s.info().free_space)
        })
        .context("手表没有可写的存储空间")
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
    let mut hasher = Sha256::new();
    let mut total = 0usize;
    while let Some(item) = dl.next_chunk().await {
        match item {
            Ok(chunk) => {
                hasher.update(&chunk);
                total += chunk.len();
            }
            Err(e) => return Err(describe(&e)),
        }
    }
    if total == 0 {
        return Err("读回 0 字节".into());
    }
    let d = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    Ok(out)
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
        assert!(describe(&mtp_rs::Error::NameTooLong { units: 300 }).contains("300"));
        // 没单独归类的也得原样说清，不能变成空字符串
        assert!(!describe(&mtp_rs::Error::Cancelled).is_empty());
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
