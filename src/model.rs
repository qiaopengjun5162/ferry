//! 通用数据结构。这一层不依赖任何 MTP 库，方便将来替换底层实现。

use crate::folder::TargetFolder;
use std::path::PathBuf;

/// 一首待传的本地音乐。`fingerprint` 是内容指纹，用于去重和判断"是否已传"，
/// 不依赖文件名——同一个内容换名字也能认出来。
#[derive(Clone, Debug)]
pub struct Song {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    /// 来源标注（家目录下第一层），仅用于界面区分
    pub source: String,
    /// 扩展名（小写，不含点）。由底层决定映射成哪个 MTP 文件类型
    pub ext: String,
    /// 内容指纹：整首文件的 SHA-256，跨版本稳定、可用于读回校验
    pub fingerprint: [u8; 32],
}

impl Song {
    pub fn size_label(&self) -> String {
        super::util::human(self.size)
    }
}

/// 计划真正发给手表的文件：本地路径 + 手表上的最终文件名。
/// 名字由 plan 层决定（可能被改写以避开佳明的幽灵条目 bug）。
#[derive(Clone, Debug)]
pub struct RemoteSong {
    pub path: PathBuf,
    pub local_name: String,
    pub remote_name: String,
    pub size: u64,
    pub ext: String,
    pub fingerprint: [u8; 32],
}

/// 手表某一目录里现有的文件
#[derive(Clone, Debug)]
pub struct StoredTrack {
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct FolderContents {
    pub folder: TargetFolder,
    pub tracks: Vec<StoredTrack>,
}

/// 手表当前的概况
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    /// 设备序列号，账本按它分片（每台手表一个账本）
    pub serial: String,
    pub total: u64,
    pub free: u64,
    /// 三个媒体目录各自的内容
    pub folders: Vec<FolderContents>,
}

impl DeviceInfo {
    pub fn tracks(&self, folder: TargetFolder) -> &[StoredTrack] {
        self.folders
            .iter()
            .find(|f| f.folder == folder)
            .map(|f| f.tracks.as_slice())
            .unwrap_or(&[])
    }

    pub fn track_count(&self, folder: TargetFolder) -> usize {
        self.tracks(folder).len()
    }

    pub fn all_tracks(&self) -> usize {
        self.folders.iter().map(|f| f.tracks.len()).sum()
    }

    /// 除指定目录外，另外两个目录里的文件（用于「这份内容已经存在别处」的判断）
    pub fn other_tracks(&self, folder: TargetFolder) -> Vec<StoredTrack> {
        self.folders
            .iter()
            .filter(|f| f.folder != folder)
            .flat_map(|f| f.tracks.iter().cloned())
            .collect()
    }
}

/// 一次批量传输的结果
#[derive(Debug, Default)]
pub struct UploadReport {
    /// MTP 接口返回成功的文件数
    pub ok: usize,
    pub fail: usize,
    pub failed: Vec<(String, String)>,
    /// 接口说成功、但传完在手表目录里找不到的文件（佳明幽灵条目或写入被吞）
    pub missing: Vec<String>,
    /// 读回内容与本地不一致的文件（(名字, 说明)）—— 比"不在"更隐蔽的损坏
    pub mismatch: Vec<(String, String)>,
    /// 读回哈希校验通过的文件：(手表上的名字, 内容 SHA-256)。
    /// 只有这里面的才写进账本 confirm / 已传记录。
    pub verified: Vec<(String, [u8; 32])>,
    /// 非致命提示（例如 ffmpeg 不可用、genre 标签没写成、读回被跳过）
    pub notes: Vec<String>,
}

impl UploadReport {
    /// 真正在手表上确认存在的文件数（旧口径：只看在不在）
    pub fn verified(&self) -> usize {
        self.ok.saturating_sub(self.missing.len())
    }

    /// 读回逐字节校验通过的文件数（新口径，最严格）
    pub fn hash_verified(&self) -> usize {
        self.verified.len()
    }

    /// 全部成功且一个没丢
    pub fn is_clean(&self) -> bool {
        self.fail == 0 && self.missing.is_empty() && self.mismatch.is_empty()
    }
}
