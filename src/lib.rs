//! Ferry · 渡 —— 把东西送进佳明，把数据算回本地。
//!
//! 入口是 `ferry <东西>`：先看里面是什么（route），再分三路送。
//!   - 歌 → 手表：scanner 扫描去重、plan 定名、device 经 MTP 写入、sent 记账本
//!   - 跑步记录 → 手表：activity 解析 GPX/TCX/ZIP 转 FIT，写进手表并读回校验
//!   - 成绩单照片 → 账号：cert 本机 OCR 认日期/距离/成绩，connect 写入 Connect
//!
//! 另外两头：`ferry workout` 把训练课表编成 FIT 写入手表（workout）；
//! `ferry run brief` / `ferry run metrics` 把本地 GPX/TCX/FIT 算成摘要与指标（activity/coach）。
//!
//! 设备层是 `MusicDevice` trait + 纯 Rust MTP 实现（libmtp 是可选退路），
//! 将来换底层库不用动上面三层。
//! 产品边界与交互硬规矩见仓库根目录的 AGENTS.md、docs/positioning.md。

// 生产代码里禁止 unwrap / expect / panic：写进 AGENTS.md 只是一句软话，
// 写在 crate 顶上才是每次编译都会当场报错的硬规矩。测试代码要 assert 方便，放行。
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod activity;
pub mod cert;
pub mod coach;
pub mod config;
pub mod connect;
pub mod device;
pub mod folder;
pub mod ledger;
pub mod model;
pub mod personal;
pub mod plan;
pub mod playlist;
pub mod route;
pub mod scanner;
pub mod sent;
pub mod tag;
pub mod usb;
pub mod util;
/// 训练计划 → FIT workout：AI 出计划，Ferry 送进佳明的「训练」目录。
pub mod workout;

pub use config::Config;
#[cfg(feature = "libmtp")]
pub use device::LibMtpDevice;
pub use device::MusicDevice;
pub use folder::TargetFolder;
pub use ledger::{Ledger, LedgerEvent};
pub use model::{
    DeviceInfo, FolderContents, RemoteSong, Song, StoredTrack, UploadReport, VerifiedUpload,
    VerifyReport,
};
pub use plan::{Plan, SkipReason, build_plan};
pub use scanner::{dedup_by_content, scan_songs};
pub use sent::SentLog;
