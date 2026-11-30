//! 手表设备层。MTP 操作被封装在 `MusicDevice` trait 后面，上层（路由、界面、
//! 账本）只认这个 trait，不关心底下是哪个库。
//!
//! 两个后端：
//!
//! - [`LibMtpDevice`]：调系统的 libmtp C 库。老、见得多，但要 `brew install libmtp`，
//!   而且它自己往 stderr 打英文日志。
//! - [`pure::PureDevice`]：纯 Rust（mtp-rs + nusb），`cargo build` 就能用，不再有
//!   外部依赖，也不会往 stderr 乱写。选它是为了替掉上面那两个毛病。
//!
//! 用哪个由 `FERRY_MTP_BACKEND` 决定（`libmtp` / `pure`），没设就是 `libmtp`。
//! 纯 Rust 那份在真表上验完之前不改成默认——它读不了表的时候，用户不该被连带
//! 失去一条本来能用的路。

use crate::activity::model::ActivityPushReport;
use crate::folder::TargetFolder;
use crate::model::{DeviceInfo, RemoteSong, UploadReport, VerifyReport};
use anyhow::Result;

pub mod libmtp;
pub mod pure;

pub use libmtp::LibMtpDevice;
pub use pure::PureDevice;

/// 流式计算本地文件的 SHA-256（复用 scanner 的实现，保持口径一致）。
pub fn hash_local_file(path: &std::path::Path) -> Option<[u8; 32]> {
    crate::scanner::content_fingerprint(path)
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

/// 按环境变量挑后端。没设、或者写了个不认识的值，都退回 libmtp——
/// 一条已经能用的路，不该因为拼错一个词就走不了。
pub fn open_device_backend() -> Box<dyn MusicDevice> {
    match std::env::var("FERRY_MTP_BACKEND").as_deref() {
        Ok("pure") => Box::new(PureDevice),
        _ => Box::new(LibMtpDevice),
    }
}

/// 供界面使用的便捷函数：读手表状态，失败时给出可读信息而不是 panic。
pub fn probe(device: &dyn MusicDevice) -> std::result::Result<DeviceInfo, String> {
    device.info().map_err(|e| e.to_string())
}
