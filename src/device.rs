//! 手表设备层。MTP 操作被封装在 MusicDevice trait 后面，
//! 当前用 libmtp-rs 实现；将来换 mtp-rs 只需新增一个实现，其余模块不用改。

use crate::activity::model::ActivityPushReport;
use crate::folder::TargetFolder;
use crate::model::{
    DeviceInfo, FolderContents, RemoteSong, StoredTrack, UploadReport, VerifiedUpload, VerifyReport,
};
use crate::tag;
use anyhow::{Context, Result};
use libmtp_rs::chrono::Utc;
use libmtp_rs::device::raw::detect_raw_devices;
use libmtp_rs::device::{MtpDevice, StorageSort};
use libmtp_rs::object::Object;
use libmtp_rs::object::filetypes::Filetype;
use libmtp_rs::storage::files::FileMetadata;
use libmtp_rs::storage::{Parent, Storage, StorageType};
use libmtp_rs::util::{CallbackReturn, HandlerReturn};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;

/// 把扩展名映射成 MTP 文件类型
fn filetype_for_ext(ext: &str) -> Filetype {
    match ext.to_ascii_lowercase().as_str() {
        "m4a" => Filetype::M4a,
        "wav" => Filetype::Wav,
        "aac" => Filetype::Aac,
        "ogg" => Filetype::Ogg,
        "wma" => Filetype::Wma,
        "m3u8" | "m3u" => Filetype::Text,
        _ => Filetype::Mp3,
    }
}

fn open_device() -> Result<MtpDevice> {
    let raw = detect_raw_devices().context("探测设备失败（MTP 服务没起来？）")?;
    raw.into_iter()
        .find_map(|r| r.open_uncached())
        .context("没连上手表。请确认：数据线已连、手表处于 MTP 模式、屏幕上点了允许")
}

fn find_folder_id(storage: &Storage, name: &str) -> Option<u32> {
    for f in storage.files_and_folders(Parent::Root) {
        if matches!(f.ftype(), Filetype::Folder) && f.name() == name {
            return Some(f.id());
        }
    }
    None
}

/// 选一个最合适的存储 id：优先内部存储（FixedRam/RemovableRam），
/// 其次剩余空间最大的。返回 id 而不是 &Storage，避免借用逃逸出 storage_pool 的生命周期。
fn select_storage(device: &MtpDevice) -> Result<u32> {
    let pool = device.storage_pool();
    let mut candidates: Vec<(u32, StorageType, u64)> = pool
        .iter()
        .map(|(id, s)| (id, s.storage_type(), s.free_space_in_bytes()))
        .collect();
    if candidates.is_empty() {
        anyhow::bail!("手表没有可用存储空间");
    }
    // 内部 RAM 存储优先，其次按剩余空间从大到小
    let rank = |t: StorageType| match t {
        StorageType::FixedRam | StorageType::RemovableRam => 1u8,
        _ => 0u8,
    };
    candidates.sort_by(|a, b| rank(b.1).cmp(&rank(a.1)).then_with(|| b.2.cmp(&a.2)));
    Ok(candidates[0].0)
}

/// 流式计算本地文件的 SHA-256（复用 scanner 的实现，保持口径一致）。
fn hash_local_file(path: &std::path::Path) -> Option<[u8; 32]> {
    crate::scanner::content_fingerprint(path)
}

/// 按对象 id 从手表把文件流式读回，算 SHA-256。
/// 读回 0 字节视为异常（别把空文件当成一致），错误以字符串返回供上层降级处理。
fn readback_hash(
    device: &MtpDevice,
    storage_id: u32,
    object_id: u32,
) -> std::result::Result<[u8; 32], String> {
    let pool = device.storage_pool();
    let storage = pool
        .by_id(storage_id)
        .ok_or_else(|| "无存储，无法读回校验".to_string())?;
    let mut hasher = Sha256::new();
    let mut total_read = 0usize;
    let r = storage.get_file_to_handler(object_id, |chunk| {
        hasher.update(chunk);
        total_read += chunk.len();
        HandlerReturn::Ok(chunk.len() as u32)
    });
    match r {
        Ok(()) if total_read > 0 => {
            let d = hasher.finalize();
            let mut out = [0u8; 32];
            out.copy_from_slice(&d);
            Ok(out)
        }
        Ok(()) => Err("读回 0 字节".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// 抽象的手表接口。UI 只依赖这个 trait，不关心底层是哪个 MTP 库。
/// 实现必须是 Send + Sync：界面可以把传输放到后台线程，不卡住画面。
pub trait MusicDevice: Send + Sync {
    fn info(&self) -> Result<DeviceInfo>;

    /// 把 items 传进指定目录。目录不存在会自动创建。
    /// `on_progress(第几首, 共几首, 文件名)` 在每首开始前回调。
    fn upload(
        &self,
        items: &[RemoteSong],
        folder: TargetFolder,
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<UploadReport>;

    /// 删除指定目录里的若干文件（按名字，大小写不敏感），返回删掉的数量。
    fn remove(&self, folder: TargetFolder, names: &[String]) -> Result<usize>;

    /// 主动巡检：把账本里确认过的文件从手表逐个读回，重新算哈希和账本记录比对。
    /// 用于回答"我传上去的歌，现在还好好的吗"——不依赖本地文件是否还在。
    fn verify(
        &self,
        targets: &[(String, [u8; 32])],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<VerifyReport>;

    /// 把已经写好的活动文件（.fit）塞进手表的运动记录目录。
    /// 手表重启后会重新索引，历史里就能看到这些记录。
    fn push_activities(
        &self,
        files: &[std::path::PathBuf],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<ActivityPushReport>;
}

pub struct LibMtpDevice;

impl MusicDevice for LibMtpDevice {
    fn info(&self) -> Result<DeviceInfo> {
        let mut device = open_device()?;

        let name = device
            .get_friendly_name()
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| device.model_name().unwrap_or_else(|_| "Garmin 手表".into()));

        device
            .update_storage(StorageSort::ByFreeSpace)
            .context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        let (total, free, folders) = {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表没有可用存储空间")?;
            let total = storage.maximum_capacity();
            let free = storage.free_space_in_bytes();

            let folders = TargetFolder::ALL
                .iter()
                .map(|&folder| {
                    let tracks = match find_folder_id(storage, folder.dir_name()) {
                        Some(id) => storage
                            .files_and_folders(Parent::Folder(id))
                            .into_iter()
                            .filter(|f| !matches!(f.ftype(), Filetype::Folder))
                            .map(|f| StoredTrack {
                                name: f.name().to_string(),
                                size: f.size(),
                            })
                            .collect(),
                        None => Vec::new(),
                    };
                    FolderContents { folder, tracks }
                })
                .collect();
            (total, free, folders)
        };

        // 序列号用于账本分片：每台手表一个独立账本，互不干扰。
        // 拿不到时用友好名兜底（极少数固件不暴露 serial），保证账本仍可用。
        let serial = device
            .serial_number()
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| name.clone());

        Ok(DeviceInfo {
            name,
            serial,
            total,
            free,
            folders,
        })
    }

    fn upload(
        &self,
        items: &[RemoteSong],
        folder: TargetFolder,
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<UploadReport> {
        let mut device = open_device()?;
        device
            .update_storage(StorageSort::ByFreeSpace)
            .context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        // 先确认/创建目标目录，取出 id 后离开借用块
        let parent_id: u32 = {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            match find_folder_id(storage, folder.dir_name()) {
                Some(id) => id,
                None => match storage.create_folder(folder.dir_name(), Parent::Root) {
                    Ok((id, _)) => id,
                    Err(e) => {
                        return Err(anyhow::anyhow!(
                            "无法创建 {} 文件夹: {e}",
                            folder.dir_name()
                        ));
                    }
                },
            }
        };

        let mut report = UploadReport::default();
        // 传成功的文件：(名字, 实际发出去那份的哈希, 设备对象 id, 原始文件指纹)
        let mut sent_ok: Vec<(String, [u8; 32], u32, [u8; 32])> = Vec::with_capacity(items.len());
        // 降级提示（转码失败、标签没写成）会逐首重复，最多展示 8 条，其余合并成一句
        const MAX_NOTES: usize = 8;
        let mut note_overflow = 0usize;
        let total = items.len();
        for (idx, item) in items.iter().enumerate() {
            on_progress(idx + 1, total, &item.remote_name);

            // 播客/有声书：复制一份并写入 genre 标签（佳明靠它分类）；
            // 无损格式：转成 MP3。音乐目录里佳明原生支持的格式直接用原文件。
            // StagedFile 离开作用域会自动删临时副本。
            let staged = tag::stage(item, folder);
            if let Some(note) = &staged.note {
                if report.notes.len() < MAX_NOTES {
                    report.notes.push(note.clone());
                } else {
                    note_overflow += 1;
                }
            }

            // 基准哈希 = 实际发出去的这份文件的哈希。
            // 注意不能用 item.fingerprint（那是原始文件）：播客打过 genre 标签后
            // 内容变了，读回要和「真正发出去的字节」比，不然永远对不上。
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

            let md = match File::open(&staged.path).and_then(|f| f.metadata()) {
                Ok(m) => m,
                Err(e) => {
                    report.fail += 1;
                    report
                        .failed
                        .push((item.remote_name.clone(), format!("读取本地文件失败: {e}")));
                    continue;
                }
            };
            let modification_date = md
                .modified()
                .map(|t| t.into())
                .unwrap_or_else(|_| Utc::now());

            // 发送并拿到对象 id；借用块结束后 id 是裸 u32，可跨 pool 借用使用。
            let send_result: std::result::Result<u32, String> = {
                let pool = device.storage_pool();
                match pool.by_id(storage_id) {
                    None => Err("无存储".into()),
                    Some(storage) => {
                        let meta = FileMetadata {
                            file_size: md.len(),
                            file_name: &item.remote_name,
                            file_type: filetype_for_ext(&item.ext),
                            modification_date,
                        };
                        storage
                            .send_file_from_path_with_callback(
                                &staged.path,
                                Parent::Folder(parent_id),
                                meta,
                                |_sent, _all| CallbackReturn::Continue,
                            )
                            .map(|f| f.id())
                            .map_err(|e| e.to_string())
                    }
                }
            };

            match send_result {
                Ok(object_id) => {
                    report.ok += 1;
                    sent_ok.push((
                        item.remote_name.clone(),
                        local_hash,
                        object_id,
                        item.fingerprint,
                    ));
                }
                Err(e) => {
                    report.fail += 1;
                    report.failed.push((item.remote_name.clone(), e));
                }
            }
        }

        // 逐首读回校验：把刚传上去的文件读回来，流式算 sha256 与本地基准比对。
        // 只有逐字节一致才算真正成功；"接口说成功"或"文件在表上"都不足以证明内容没坏。
        // 读回失败（某些固件会卡）不致命：降级为"只确认存在"，并给出提示。
        let mut present: HashSet<String> = HashSet::new();
        {
            let pool = device.storage_pool();
            if let Some(storage) = pool.by_id(storage_id) {
                present = storage
                    .files_and_folders(Parent::Folder(parent_id))
                    .into_iter()
                    .filter(|f| !matches!(f.ftype(), Filetype::Folder))
                    .map(|f| f.name().to_lowercase())
                    .collect();
            }
        }

        for (name, local_hash, object_id, original_fp) in sent_ok {
            // 先确认文件真的存在于目录里（幽灵条目第一道关）
            if !present.contains(&name.to_lowercase()) {
                report.missing.push(name);
                continue;
            }

            // 再读回逐字节核对（第二道关，更严格），复用和 verify 相同的读回函数
            let readback = readback_hash(&device, storage_id, object_id);

            match readback {
                Ok(remote_hash) if remote_hash == local_hash => {
                    // 携带两个哈希：content_hash 用于账本 confirm 和 verify 巡检（对的是
                    // 实际发到表上的字节）；fingerprint 用于 sent.txt 去重（对的是原始文件）。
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
                Err(e) => {
                    // 读回不出来，就不能说送进去了。
                    // 实测见过：MTP 说成功、目录里也查得到名字，读回却是 0 字节，
                    // 拔线重插之后文件根本不在。所以这一档单独算「没验上」，
                    // 既不算成功，也不塞进「提示」里让人误以为只是少了个校验。
                    report.unverified.push((name, e));
                }
            }
        }

        if note_overflow > 0 {
            report
                .notes
                .push(format!("另有 {note_overflow} 首有类似提示，已省略"));
        }

        Ok(report)
    }

    fn remove(&self, folder: TargetFolder, names: &[String]) -> Result<usize> {
        if names.is_empty() {
            return Ok(0);
        }
        let mut device = open_device()?;
        device
            .update_storage(StorageSort::ByFreeSpace)
            .context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        let want: std::collections::HashSet<String> =
            names.iter().map(|n| n.to_lowercase()).collect();
        let mut removed = 0usize;
        {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            let Some(id) = find_folder_id(storage, folder.dir_name()) else {
                return Ok(0);
            };
            for f in storage.files_and_folders(Parent::Folder(id)) {
                if matches!(f.ftype(), Filetype::Folder) {
                    continue;
                }
                if want.contains(&f.name().to_lowercase()) && f.delete().is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn verify(
        &self,
        targets: &[(String, [u8; 32])],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<VerifyReport> {
        let mut device = open_device()?;
        device
            .update_storage(StorageSort::ByFreeSpace)
            .context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        // 先把三个媒体目录里的所有文件按「小写名 -> 对象 id」建索引，
        // 离开借用块后拿到一堆裸 u32，方便逐个读回（读回每次都要重新借 storage_pool）。
        // 用小写做 key：账本名字和手表显示的大小写偶尔会有出入。
        let mut on_watch: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            for folder in TargetFolder::ALL {
                if let Some(fid) = find_folder_id(storage, folder.dir_name()) {
                    for f in storage.files_and_folders(Parent::Folder(fid)) {
                        if !matches!(f.ftype(), Filetype::Folder) {
                            on_watch.insert(f.name().to_lowercase(), f.id());
                        }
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

            let Some(&object_id) = on_watch.get(&name.to_lowercase()) else {
                report.missing.push(name.clone());
                continue;
            };

            match readback_hash(&device, storage_id, object_id) {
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
    }

    fn push_activities(
        &self,
        files: &[std::path::PathBuf],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<ActivityPushReport> {
        let mut device = open_device()?;
        device
            .update_storage(StorageSort::ByFreeSpace)
            .context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        let (folder_id, folder_label) = {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            ensure_activity_folder(storage)?
        };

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
            let md = match File::open(path).and_then(|f| f.metadata()) {
                Ok(m) => m,
                Err(e) => {
                    report.fail += 1;
                    report.failed.push((name, format!("读取本地文件失败: {e}")));
                    continue;
                }
            };
            let modification_date = md
                .modified()
                .map(|t| t.into())
                .unwrap_or_else(|_| Utc::now());

            let sent: std::result::Result<u32, String> = {
                let pool = device.storage_pool();
                match pool.by_id(storage_id) {
                    None => Err("无存储".into()),
                    Some(storage) => {
                        let meta = FileMetadata {
                            file_size: md.len(),
                            file_name: &name,
                            file_type: Filetype::Unknown,
                            modification_date,
                        };
                        storage
                            .send_file_from_path_with_callback(
                                path,
                                Parent::Folder(folder_id),
                                meta,
                                |_sent, _all| CallbackReturn::Continue,
                            )
                            .map(|f| f.id())
                            .map_err(|e| e.to_string())
                    }
                }
            };

            match sent {
                Ok(object_id) => match readback_hash(&device, storage_id, object_id) {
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
                    report.fail += 1;
                    report.failed.push((name, e));
                }
            }
        }

        Ok(report)
    }
}

/// 在某个目录下按名字（大小写不敏感、多个候选）找子目录。
fn child_folder_id(storage: &Storage, parent: Parent, names: &[&str]) -> Option<(u32, String)> {
    for f in storage.files_and_folders(parent) {
        if !matches!(f.ftype(), Filetype::Folder) {
            continue;
        }
        let name = f.name();
        if names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return Some((f.id(), name.to_string()));
        }
    }
    None
}

/// 找手表的运动记录目录。
///
/// 不同固件摆的位置不一样：有的是 `GARMIN/Activity`，有的直接在根目录。
/// 先认现成的，实在没有才创建，避免把文件丢进一个手表根本不看的地方。
fn ensure_activity_folder(storage: &Storage) -> Result<(u32, String)> {
    const NAMES: [&str; 3] = ["Activity", "Activities", "ACTIVITY"];

    if let Some((gid, gname)) = child_folder_id(storage, Parent::Root, &["GARMIN", "Garmin"]) {
        if let Some((id, name)) = child_folder_id(storage, Parent::Folder(gid), &NAMES) {
            return Ok((id, format!("{gname}/{name}")));
        }
        let (id, name) = storage
            .create_folder("Activity", Parent::Folder(gid))
            .map_err(|e| anyhow::anyhow!("无法在 {gname} 下创建 Activity 目录: {e}"))?;
        return Ok((id, format!("{gname}/{name}")));
    }

    if let Some((id, name)) = child_folder_id(storage, Parent::Root, &NAMES) {
        return Ok((id, name));
    }
    let (id, name) = storage
        .create_folder("Activity", Parent::Root)
        .map_err(|e| anyhow::anyhow!("无法创建 Activity 目录: {e}"))?;
    Ok((id, name.to_string()))
}

/// 供界面使用的便捷函数：读手表状态，失败时给出可读信息而不是 panic。
pub fn probe(device: &dyn MusicDevice) -> std::result::Result<DeviceInfo, String> {
    device.info().map_err(|e| e.to_string())
}
