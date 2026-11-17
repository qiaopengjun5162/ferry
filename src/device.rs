//! 手表设备层。MTP 操作被封装在 MusicDevice trait 后面，
//! 当前用 libmtp-rs 实现；将来换 mtp-rs 只需新增一个实现，其余模块不用改。

use crate::folder::TargetFolder;
use crate::model::{DeviceInfo, FolderContents, RemoteSong, StoredTrack, UploadReport};
use crate::tag;
use anyhow::{Context, Result};
use libmtp_rs::chrono::Utc;
use libmtp_rs::device::raw::detect_raw_devices;
use libmtp_rs::device::{MtpDevice, StorageSort};
use libmtp_rs::object::filetypes::Filetype;
use libmtp_rs::object::Object;
use libmtp_rs::storage::files::FileMetadata;
use libmtp_rs::storage::{Parent, Storage, StorageType};
use libmtp_rs::util::CallbackReturn;
use std::fs::File;

/// 把扩展名映射成 MTP 文件类型
fn filetype_for_ext(ext: &str) -> Filetype {
    match ext.to_ascii_lowercase().as_str() {
        "m4a" => Filetype::M4a,
        "wav" => Filetype::Wav,
        "aac" => Filetype::Aac,
        "ogg" => Filetype::Ogg,
        "wma" => Filetype::Wma,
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

        device.update_storage(StorageSort::ByFreeSpace).context("读取手表存储失败")?;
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
                            .map(|f| StoredTrack { name: f.name().to_string(), size: f.size() })
                            .collect(),
                        None => Vec::new(),
                    };
                    FolderContents { folder, tracks }
                })
                .collect();
            (total, free, folders)
        };

        Ok(DeviceInfo { name, total, free, folders })
    }

    fn upload(
        &self,
        items: &[RemoteSong],
        folder: TargetFolder,
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<UploadReport> {
        let mut device = open_device()?;
        device.update_storage(StorageSort::ByFreeSpace).context("读取手表存储失败")?;
        let storage_id = select_storage(&device)?;

        // 先确认/创建目标目录，取出 id 后离开借用块
        let parent_id: u32 = {
            let pool = device.storage_pool();
            let storage = pool.by_id(storage_id).context("手表无存储")?;
            match find_folder_id(storage, folder.dir_name()) {
                Some(id) => id,
                None => match storage.create_folder(folder.dir_name(), Parent::Root) {
                    Ok((id, _)) => id,
                    Err(e) => return Err(anyhow::anyhow!("无法创建 {} 文件夹: {e}", folder.dir_name())),
                },
            }
        };

        let mut report = UploadReport::default();
        let mut sent_ok: Vec<String> = Vec::with_capacity(items.len());
        let total = items.len();
        for (idx, item) in items.iter().enumerate() {
            on_progress(idx + 1, total, &item.remote_name);

            // 播客/有声书：复制一份并写入 genre 标签（佳明靠它分类），
            // 音乐目录直接用原文件。StagedFile 离开作用域会自动删临时副本。
            let staged = tag::stage(item, folder);
            if let Some(note) = &staged.note {
                report.notes.push(note.clone());
            }

            let md = match File::open(&staged.path).and_then(|f| f.metadata()) {
                Ok(m) => m,
                Err(e) => {
                    report.fail += 1;
                    report.failed.push((item.remote_name.clone(), format!("读取本地文件失败: {e}")));
                    continue;
                }
            };
            let modification_date = md.modified().map(|t| t.into()).unwrap_or_else(|_| Utc::now());

            // 在块内完成发送并立即消费结果，避免借用逃逸出 pool 生命周期
            let result: std::result::Result<(), String> = {
                let pool = device.storage_pool();
                let storage = pool.by_id(storage_id);
                match storage {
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
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    }
                }
            };

            match result {
                Ok(()) => {
                    report.ok += 1;
                    sent_ok.push(item.remote_name.clone());
                }
                Err(e) => {
                    report.fail += 1;
                    report.failed.push((item.remote_name.clone(), e));
                }
            }
        }

        // 传完再读一遍目录，逐个确认文件真的出现在手表上。
        // 佳明的幽灵条目 bug 就是"接口说成功、文件其实不在"，只靠返回值看不出来。
        if !sent_ok.is_empty() {
            let present: std::collections::HashSet<String> = {
                let pool = device.storage_pool();
                match pool.by_id(storage_id) {
                    Some(storage) => storage
                        .files_and_folders(Parent::Folder(parent_id))
                        .into_iter()
                        .filter(|f| !matches!(f.ftype(), Filetype::Folder))
                        .map(|f| f.name().to_lowercase())
                        .collect(),
                    None => std::collections::HashSet::new(),
                }
            };
            for name in sent_ok {
                if !present.contains(&name.to_lowercase()) {
                    report.missing.push(name);
                }
            }
        }

        Ok(report)
    }

    fn remove(&self, folder: TargetFolder, names: &[String]) -> Result<usize> {
        if names.is_empty() {
            return Ok(0);
        }
        let mut device = open_device()?;
        device.update_storage(StorageSort::ByFreeSpace).context("读取手表存储失败")?;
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
}

/// 供界面使用的便捷函数：读手表状态，失败时给出可读信息而不是 panic。
pub fn probe(device: &dyn MusicDevice) -> std::result::Result<DeviceInfo, String> {
    device.info().map_err(|e| e.to_string())
}
