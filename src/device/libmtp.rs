//! libmtp 后端：调系统的 libmtp 动态库（`brew install libmtp`）。
//!
//! 优点是老、什么设备都见过；缺点是每台机器都得先装那套 C 库，而且它会
//! 直接往 stderr 打自己的英文日志（改不掉）。纯 Rust 的 `pure` 后端就是
//! 为了替掉这两个毛病，那份实现验证通过之前，这里仍是默认。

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
use libmtp_rs::storage::{AccessCapability, Parent, Storage, StorageType};
use libmtp_rs::util::{CallbackReturn, HandlerReturn};
use std::collections::HashSet;
use std::fs::File;

use super::{
    BackHasher, MusicDevice, NoteBuffer, Readback, StorageFacts, UsbId, VS_LEDGER, VS_LOCAL,
    describe_usb, find_garmin, hash_local_file, is_named_folder, judge_readback,
    pick_storage_index, running_conflict_hint, should_delete, wanted_set,
};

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
    let ids: Vec<UsbId> = raw
        .iter()
        .map(|r| {
            let e = r.device_entry();
            UsbId {
                vendor_id: e.vendor_id,
                product_id: e.product_id,
                vendor: Some(e.vendor),
                product: Some(e.product),
            }
        })
        .collect();

    // 认得出手表就先开手表：同时插着手机和表时，枚举到的第一台常常是手机，
    // 打开它就会把歌传进手机。（另一半在 `pure` 里，挑的规矩只有 device::find_garmin 一份。）
    if let Some(i) = find_garmin(&ids) {
        if let Some(d) = raw[i].open_uncached() {
            return Ok(d);
        }
        anyhow::bail!(
            "认出手表了但打不开。拔掉数据线重插，屏幕上点「允许」再试{}",
            running_conflict_hint()
        );
    }

    // 认不出厂商、但 USB 上只有一台设备——那就是它，照旧打开。
    // 宁可像以前一样能用，也不要因为「没认出厂商名」把唯一一台表挡在外面。
    if let [only] = raw.as_slice()
        && let Some(d) = only.open_uncached()
    {
        return Ok(d);
    }

    let extra = describe_usb(&ids).unwrap_or_default();
    anyhow::bail!(
        "没连上手表。请确认：数据线已连、手表处于 MTP 模式、屏幕上点了允许{extra}{}",
        running_conflict_hint()
    );
}

fn find_folder_id(storage: &Storage, name: &str) -> Option<u32> {
    // 判据在 device::is_named_folder，和 pure 那份共用：
    // 文件名大小写在两边不一致过（账本记 `晴天.MP3`、表上叫 `晴天.mp3`）。
    for f in storage.files_and_folders(Parent::Root) {
        if is_named_folder(matches!(f.ftype(), Filetype::Folder), f.name(), name) {
            return Some(f.id());
        }
    }
    None
}

/// 选一个最合适的存储 id：可写优先，其次内部存储（FixedRam/RemovableRam），
/// 再次剩余空间最大的。挑的规矩在 `device::pick_storage_index`，和 `pure` 共用一份。
/// 返回 id 而不是 &Storage，避免借用逃逸出 storage_pool 的生命周期。
fn select_storage(device: &MtpDevice) -> Result<u32> {
    let pool = device.storage_pool();
    let entries: Vec<(u32, StorageFacts)> = pool
        .iter()
        .map(|(id, s)| {
            (
                id,
                StorageFacts {
                    writable: matches!(s.access_capability(), AccessCapability::ReadWrite),
                    ram_like: matches!(
                        s.storage_type(),
                        StorageType::FixedRam | StorageType::RemovableRam
                    ),
                    free: s.free_space_in_bytes(),
                },
            )
        })
        .collect();
    let facts: Vec<StorageFacts> = entries.iter().map(|(_, f)| *f).collect();
    let idx = pick_storage_index(&facts).context("手表没有可用存储空间")?;
    Ok(entries[idx].0)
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
    let mut hasher = BackHasher::new();
    let r = storage.get_file_to_handler(object_id, |chunk| {
        hasher.feed(chunk);
        HandlerReturn::Ok(chunk.len() as u32)
    });
    // 「读回 0 字节」的判据在 BackHasher 里，和 pure 那份共用一份。
    match r {
        Ok(()) => hasher.finish(),
        Err(e) => Err(e.to_string()),
    }
}

/// libmtp 后端。同一块表上它和 `pure::PureDevice` 该给出一样的结果。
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
        let mut notes = NoteBuffer::new(MAX_NOTES);
        let total = items.len();
        for (idx, item) in items.iter().enumerate() {
            on_progress(idx + 1, total, &item.remote_name);

            // 播客/有声书：复制一份并写入 genre 标签（佳明靠它分类）；
            // 无损格式：转成 MP3。音乐目录里佳明原生支持的格式直接用原文件。
            // StagedFile 离开作用域会自动删临时副本。
            let staged = tag::stage(item, folder);
            if let Some(note) = &staged.note {
                notes.add(note.clone());
            }

            // 基准哈希 = 实际发出去的这份文件的哈希。
            // 注意不能用 item.fingerprint（那是原始文件）：播客打过 genre 标签后
            // 内容变了，读回要和「真正发出去的字节」比，不然永远对不上。
            let local_hash = match hash_local_file(&staged.path) {
                Some(h) => h,
                None => {
                    report.fail_once(&item.remote_name, "读取本地文件失败");
                    continue;
                }
            };

            let md = match File::open(&staged.path).and_then(|f| f.metadata()) {
                Ok(m) => m,
                Err(e) => {
                    report.fail_once(&item.remote_name, format!("读取本地文件失败: {e}"));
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
                    report.ok_once();
                    sent_ok.push((
                        item.remote_name.clone(),
                        local_hash,
                        object_id,
                        item.fingerprint,
                    ));
                }
                Err(e) => {
                    report.fail_once(&item.remote_name, e);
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

            match judge_readback(VS_LOCAL, &local_hash, readback) {
                Readback::Match => {
                    // 携带两个哈希：content_hash 用于账本 confirm 和 verify 巡检（对的是
                    // 实际发到表上的字节）；fingerprint 用于 sent.txt 去重（对的是原始文件）。
                    report.verified.push(VerifiedUpload {
                        name,
                        fingerprint: original_fp,
                        content_hash: local_hash,
                    });
                }
                Readback::Mismatch(why) => {
                    report.mismatch.push((name, why));
                }
                Readback::Unreadable(e) => {
                    // 读回不出来，就不能说送进去了。
                    // 实测见过：MTP 说成功、目录里也查得到名字，读回却是 0 字节，
                    // 拔线重插之后文件根本不在。所以这一档单独算「没验上」，
                    // 既不算成功，也不塞进「提示」里让人误以为只是少了个校验。
                    report.unverified.push((name, e));
                }
            }
        }

        report.notes = notes.finish();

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

        let want = wanted_set(names);
        let mut removed: Vec<bool> = Vec::new();
        {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            let Some(id) = find_folder_id(storage, folder.dir_name()) else {
                return Ok(0);
            };
            for f in storage.files_and_folders(Parent::Folder(id)) {
                let is_file = !matches!(f.ftype(), Filetype::Folder);
                if should_delete(f.name(), is_file, &want) {
                    removed.push(f.delete().is_ok());
                }
            }
        }
        // 数一次，不靠在三个分支里各 `+= 1`
        Ok(removed.iter().filter(|ok| **ok).count())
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
        let mut judged: Vec<(String, Readback)> = Vec::with_capacity(total);
        for (idx, (name, expected_hash)) in targets.iter().enumerate() {
            on_progress(idx + 1, total, name);

            let Some(&object_id) = on_watch.get(&name.to_lowercase()) else {
                report.missing.push(name.clone());
                continue;
            };

            judged.push((
                name.clone(),
                judge_readback(
                    VS_LEDGER,
                    expected_hash,
                    readback_hash(&device, storage_id, object_id),
                ),
            ));
        }
        // 一致的那一档从结果里数，不在 match 分支里 `+= 1`
        report.ok = judged
            .iter()
            .filter(|(_, r)| matches!(r, Readback::Match))
            .count();
        for (name, outcome) in judged {
            match outcome {
                Readback::Mismatch(why) => report.corrupt.push((name, why)),
                Readback::Unreadable(why) => report.unreadable.push((name, why)),
                Readback::Match => {}
            }
        }

        Ok(report)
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

/// 活动记录和训练计划共用写入通道，只有目标目录不同。
fn push_to_data_folder(
    files: &[std::path::PathBuf],
    names: &[&str],
    create_as: &str,
    on_progress: &mut dyn FnMut(usize, usize, &str),
) -> Result<ActivityPushReport> {
    {
        let mut device = open_device()?;
        device
            .update_storage(StorageSort::ByFreeSpace)
            .context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        let (folder_id, folder_label) = {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            ensure_data_folder(storage, names, create_as)?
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
                    report.fail_once(&path.display().to_string(), "文件名不是合法 UTF-8");
                    continue;
                }
            };
            on_progress(idx + 1, files.len(), &name);

            let local_hash = match hash_local_file(path) {
                Some(h) => h,
                None => {
                    report.fail_once(&name, "读取本地文件失败");
                    continue;
                }
            };
            let md = match File::open(path).and_then(|f| f.metadata()) {
                Ok(m) => m,
                Err(e) => {
                    report.fail_once(&name, format!("读取本地文件失败: {e}"));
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
                Ok(object_id) => match judge_readback(
                    VS_LOCAL,
                    &local_hash,
                    readback_hash(&device, storage_id, object_id),
                ) {
                    Readback::Match => report.ok_once(),
                    Readback::Mismatch(why) => report.fail_once(&name, why),
                    Readback::Unreadable(e) => {
                        // 读回通道不可用时只确认「文件在」，不谎报校验通过
                        report.ok_once();
                        report
                            .notes
                            .push(format!("{name} 已写入，但没能读回校验：{e}"));
                    }
                },
                Err(e) => report.fail_once(&name, e),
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
fn ensure_data_folder(storage: &Storage, names: &[&str], create_as: &str) -> Result<(u32, String)> {
    if let Some((gid, gname)) = child_folder_id(storage, Parent::Root, &["GARMIN", "Garmin"]) {
        if let Some((id, name)) = child_folder_id(storage, Parent::Folder(gid), names) {
            return Ok((id, format!("{gname}/{name}")));
        }
        let (id, name) = storage
            .create_folder(create_as, Parent::Folder(gid))
            .map_err(|e| anyhow::anyhow!("无法在 {gname} 下创建 {create_as} 目录: {e}"))?;
        return Ok((id, format!("{gname}/{name}")));
    }

    if let Some((id, name)) = child_folder_id(storage, Parent::Root, names) {
        return Ok((id, name));
    }
    let (id, name) = storage
        .create_folder(create_as, Parent::Root)
        .map_err(|e| anyhow::anyhow!("无法创建 {create_as} 目录: {e}"))?;
    Ok((id, name.to_string()))
}

/// 与 pure 后端一致：活动记录写 Activity，训练计划写 Workouts
/// （佳明官方 profile 里 workout 文件类型的 `Directory=Workouts`）。
const ACTIVITY_DIR_NAMES: &[&str] = &["Activity", "Activities", "ACTIVITY"];
const WORKOUT_DIR_NAMES: &[&str] = &["Workouts", "Workout", "WORKOUTS"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 每种扩展名对应mtp的文件类型() {
        // 映射错了不会报错，只会在表上变成「未知类型」——用户看到的是歌不见了。
        // libmtp 的 `Filetype` 没实现 PartialEq，只能比 Debug 名。
        let kind = |ext: &str| format!("{:?}", filetype_for_ext(ext));
        assert_eq!(kind("m4a"), "M4a");
        assert_eq!(kind("M4A"), "M4a", "大写也算");
        assert_eq!(kind("wav"), "Wav");
        assert_eq!(kind("aac"), "Aac");
        assert_eq!(kind("ogg"), "Ogg");
        assert_eq!(kind("wma"), "Wma");
        assert_eq!(kind("m3u"), "Text", "播放列表是文本");
        assert_eq!(kind("m3u8"), "Text");
        // 其余一律按 mp3：传之前已经统一转成 mp3 了
        assert_eq!(kind("mp3"), "Mp3");
        assert_eq!(kind("flac"), "Mp3", "无损已转码");
        assert_eq!(kind(""), "Mp3");
    }

    #[test]
    fn 提示收纳和pure那份共用() {
        // 这里只确认拿到的确实是同一份实现（上限 8 条，第 9 条起并成一句）
        let mut notes = NoteBuffer::new(8);
        for i in 0..10 {
            notes.add(format!("第 {i} 首"));
        }
        let out = notes.finish();
        assert_eq!(out.len(), 9);
        assert_eq!(out[8], "另有 2 首有类似提示，已省略");
    }
}
