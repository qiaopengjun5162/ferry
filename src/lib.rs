//! Ferry · 渡 —— 把本地媒体与数据摆渡过河，送进佳明手表的工具。
//!
//! 架构分三层，界面与核心解耦：
//!   - 核心层：scanner（扫描/去重）、plan（传输计划/命名）、sent（已传记录）、model（数据结构）
//!   - 设备层：device::MusicDevice trait + libmtp 实现，将来可换 mtp-rs
//!   - 界面层：tui（终端彩色界面）、以及 bin/ferry 命令行入口
//!
//! 这样将来换底层库、或接到别的平台（CLI / 图形界面 / 服务），都不用动核心逻辑。

pub mod activity;
pub mod cert;
pub mod config;
pub mod connect;
pub mod device;
pub mod folder;
pub mod ledger;
pub mod model;
pub mod plan;
pub mod personal;
pub mod playlist;
pub mod route;
pub mod scanner;
pub mod sent;
pub mod tag;
pub mod tui;
pub mod util;

pub use config::Config;
pub use device::{LibMtpDevice, MusicDevice};
pub use folder::TargetFolder;
pub use ledger::{Ledger, LedgerEvent};
pub use model::{
    DeviceInfo, FolderContents, RemoteSong, Song, StoredTrack, UploadReport, VerifiedUpload,
    VerifyReport,
};
pub use plan::{build_plan, Plan, SkipReason};
pub use scanner::{dedup_by_content, scan_songs};
pub use sent::SentLog;
