//! 手表设备层。MTP 操作被封装在 `MusicDevice` trait 后面，上层（路由、界面、
//! 账本）只认这个 trait，不关心底下是哪个库。
//!
//! 两个后端：
//!
//! - `pure::PureDevice`：纯 Rust（mtp-rs + nusb），`cargo build` 就能用，零系统依赖，
//!   也不往 stderr 乱写。默认就是它。
//! - `LibMtpDevice`：调系统的 libmtp C 库。老、见得多，但要 `brew install libmtp`，
//!   而且它自己往 stderr 打英文日志。**只在 `libmtp` feature 下编译进来**，
//!   作为显式退路——万一某块表 pure 不认，用 `just install-libmtp` 开。
//!
//! 用哪个由 `FERRY_MTP_BACKEND` 决定（`pure` / `libmtp`），没设就是 `pure`。
//! 2026-11-30 在真表（Forerunner 265）上把读、写两条都验过一致后切了默认。
//! 没开 `libmtp` feature 时，即便环境变量写了 `libmtp` 也安全退回 pure，
//! 不让用户因为一个编不进来的后端卡住。

use crate::activity::model::ActivityPushReport;
use crate::folder::TargetFolder;
use crate::model::{DeviceInfo, RemoteSong, UploadReport, VerifyReport};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

// libmtp 后端默认不编：它是显式退路，不是默认路径。开 feature 才有。
pub(crate) mod attach;
#[cfg(feature = "libmtp")]
pub mod libmtp;
pub mod pure;

#[cfg(feature = "libmtp")]
pub use libmtp::LibMtpDevice;
pub use pure::PureDevice;

/// 流式计算本地文件的 SHA-256（复用 scanner 的实现，保持口径一致）。
pub fn hash_local_file(path: &std::path::Path) -> Option<[u8; 32]> {
    crate::scanner::content_fingerprint(path)
}

/// 找目录时用：它是目录，而且名字对得上（不区分大小写）。
///
/// 两个后端都得做这件事，判据只留一份：libmtp 那边 `matches!` 和 `==` 写在一起，
/// 只改一个符号（`==` 改 `!=`、`&&` 改 `||`）的后果都是「把文件当目录、或把别的目录
/// 当目标」——那会把歌传到错的地方。
pub(crate) fn is_named_folder(kind_is_folder: bool, name: &str, want: &str) -> bool {
    kind_is_folder && name.eq_ignore_ascii_case(want)
}

/// 待删清单统一转小写：账本里记的名字和手表上的大小写经常不一致。
pub(crate) fn wanted_set(names: &[String]) -> HashSet<String> {
    names.iter().map(|n| n.to_lowercase()).collect()
}

/// 只删「文件」，且名字在清单里（大小写不敏感）。
/// 目录即使同名也不能碰——那可能是一整个文件夹。
pub(crate) fn should_delete(name: &str, is_file: bool, want: &HashSet<String>) -> bool {
    is_file && want.contains(&name.to_lowercase())
}

/// 边读边算的哈希累加器，顺便记住一共收了多少字节。
///
/// 抽出来是因为「读回 0 字节」这条判据是防幽灵条目的最后一道关，而它只能靠
/// 喂块来测——真连手表跑不了单测，这段逻辑就永远没人验证过。
pub(crate) struct BackHasher {
    hasher: Sha256,
    total: usize,
}

impl BackHasher {
    pub(crate) fn new() -> Self {
        Self {
            hasher: Sha256::new(),
            total: 0,
        }
    }

    pub(crate) fn feed(&mut self, chunk: &[u8]) {
        self.hasher.update(chunk);
        self.total += chunk.len();
    }

    /// 一块都没读到就是「没验上」，不能拿空文件的哈希去和本地的比。
    pub(crate) fn finish(self) -> std::result::Result<[u8; 32], String> {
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
pub(crate) struct NoteBuffer {
    notes: Vec<String>,
    max: usize,
    overflow: usize,
}

impl NoteBuffer {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            notes: Vec::new(),
            max,
            overflow: 0,
        }
    }

    pub(crate) fn add(&mut self, note: String) {
        if self.notes.len() < self.max {
            self.notes.push(note);
        } else {
            self.overflow += 1;
        }
    }

    pub(crate) fn finish(mut self) -> Vec<String> {
        if self.overflow > 0 {
            self.notes
                .push(format!("另有 {} 首有类似提示，已省略", self.overflow));
        }
        self.notes
    }
}

/// 读回比对的三种结局，各自对应报告里的一档，不许混。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Readback {
    /// 一个字节不差
    Match,
    /// 内容对不上：设备上那份坏了、或者根本不是这一份
    Mismatch(String),
    /// 根本没读到（通道断了、读回 0 字节）——不能当成「一致」
    Unreadable(String),
}

/// 跟谁比：本地文件，还是账本记录。用户看到的那句话得说清是哪个。
pub(crate) const VS_LOCAL: &str = "读回内容与本地不一致";
pub(crate) const VS_LEDGER: &str = "内容与账本记录不符";

/// 拿「期望的哈希」和「从手表读回来的结果」下判断。
///
/// 抽成纯函数是因为「内容对不上」这一档在正常设备上造不出来：
/// 上传写什么、读回就读什么。可它恰恰是最需要说清的一档
/// （手表上那份坏了），所以只能直接喂两个哈希来问。
pub(crate) fn judge_readback(
    label: &str,
    expected: &[u8; 32],
    got: std::result::Result<[u8; 32], String>,
) -> Readback {
    match got {
        Ok(h) if &h == expected => Readback::Match,
        Ok(h) => Readback::Mismatch(format!(
            "{label}（{} / 手表 {}）",
            hex::encode(expected),
            hex::encode(h)
        )),
        Err(e) => Readback::Unreadable(e),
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

    /// 把编译好的训练计划（.fit workout）塞进手表的 Workouts 目录。
    /// 表上「训练 → 训练计划」里能看到，按步骤引导执行。
    /// 和活动共用同一套「写入后读回哈希」的校验，只是目标目录不同。
    fn push_workouts(
        &self,
        files: &[std::path::PathBuf],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<ActivityPushReport>;
}

/// 佳明的 USB 厂商号。接了好几台 MTP 设备时靠它认出手表——
/// 不能「打开第一台」，那可能是一台手机。
pub(crate) use attach::GARMIN_VID;

/// USB 上看到的一台设备，只留挑选要用的几项。
/// 两个后端各自把自己的结构映射过来，挑的规矩只有这里一份。
pub(crate) struct UsbId<'a> {
    pub vendor_id: u16,
    pub product_id: u16,
    /// 厂商名：libmtp 给的是内置表里的名字，mtp-rs 给的是 USB 描述符里的
    pub vendor: Option<&'a str>,
    pub product: Option<&'a str>,
}

/// 每个设备按什么依据认成 Garmin（优先级从高到低）。
pub(crate) fn garmin_rank(d: &UsbId<'_>) -> Option<attach::GarminRank> {
    if d.vendor_id == GARMIN_VID {
        Some(attach::GarminRank::VendorId)
    } else if d.vendor.is_some_and(|v| v.eq_ignore_ascii_case("garmin")) {
        Some(attach::GarminRank::VendorName)
    } else if d
        .product
        .is_some_and(|p| p.to_ascii_lowercase().contains("garmin"))
    {
        Some(attach::GarminRank::ProductName)
    } else {
        None
    }
}

/// 哪一台是手表。先按厂商号，再按厂商名，最后看产品名里有没有 garmin。
/// 找不到就返回 `None`——宁可报「没找到」，也不猜。
#[cfg(any(feature = "libmtp", test))]
pub(crate) fn find_garmin(list: &[UsbId<'_>]) -> Option<usize> {
    attach::find_garmin_ranked(list.iter().map(garmin_rank))
}

/// 认不出手表时给用户看的清单。空列表返回 `None`——没插东西就别念一串空话。
pub(crate) fn describe_usb(list: &[UsbId<'_>]) -> Option<String> {
    if list.is_empty() {
        return None;
    }
    let items: Vec<String> = list
        .iter()
        .map(|d| {
            format!(
                "{:04x}:{:04x} {}",
                d.vendor_id,
                d.product_id,
                d.product.unwrap_or("(没报型号)")
            )
        })
        .collect();
    Some(format!(
        "\n现在 USB 上有这些设备，但没一个像手表：{}",
        items.join("、")
    ))
}

/// 会占住 macOS USB/MTP 接口的常见程序（长名字放前面，避免把 Helper 只报成主程序）。
const CONFLICT_APPS: &[&str] = &[
    "Android File Transfer Agent",
    "Android File Transfer",
    "Garmin Express Service",
    "Garmin Express Helper",
    "GarminDeviceService",
    "Garmin Express",
    "OpenMTP",
    "AndroidFileTransfer",
];

/// 从 `ps -axo pid=,args=` 的输出里找出占用 USB 的常见程序（每行最多认一个，去重）。
fn find_conflicts(ps_output: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in ps_output.lines() {
        if let Some(hit) = CONFLICT_APPS.iter().find(|name| line.contains(**name))
            && !found.iter().any(|x| x == hit)
        {
            found.push((*hit).to_string());
        }
    }
    found
}

/// 冲突程序的提示；没有冲突返回空串（不留噪音）。
fn conflict_hint_from(ps_output: &str) -> String {
    let found = find_conflicts(ps_output);
    if found.is_empty() {
        String::new()
    } else {
        format!(
            "\n可能是这些程序占着 USB 接口：{}。关掉它们后再插一次数据线。",
            found.join("、")
        )
    }
}

/// 当前机器上有没有占用 USB/MTP 的常见程序；查不到就返回空串，不把诊断失败变成失败。
pub(crate) fn running_conflict_hint() -> String {
    #[cfg(unix)]
    {
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-axo", "pid=,args="])
            .output()
            && out.status.success()
        {
            return conflict_hint_from(&String::from_utf8_lossy(&out.stdout));
        }
    }
    String::new()
}

#[cfg(test)]
mod shared_tests {
    use super::*;

    #[test]
    fn 发现占用usb的冲突程序并给建议() {
        let ps = "  101 /Applications/Garmin Express.app/Contents/MacOS/Garmin Express\n\
                  202 /Applications/OpenMTP.app/Contents/MacOS/OpenMTP\n\
                  303 /Applications/Garmin Express.app/Contents/MacOS/Garmin Express Helper\n\
                  404 /Applications/OpenMTP.app/Contents/MacOS/OpenMTP\n\
                  505 -zsh\n";
        assert_eq!(
            find_conflicts(ps),
            vec!["Garmin Express", "OpenMTP", "Garmin Express Helper"]
        );
        let hint = conflict_hint_from(ps);
        assert!(hint.contains("Garmin Express") && hint.contains("OpenMTP"));
        assert!(hint.contains("关掉"));
        // 长名字优先：Service 不被缩成主程序名
        assert_eq!(
            find_conflicts("  1 /Library/.../Garmin Express Service"),
            vec!["Garmin Express Service"]
        );
        assert!(conflict_hint_from("  1 -zsh\n  2 Finder\n").is_empty());
    }

    #[test]
    fn 找目录要同时满足是目录和名字对得上() {
        // 是目录、名字一致（大小写不敏感）
        assert!(is_named_folder(true, "Music", "Music"));
        assert!(is_named_folder(true, "MUSIC", "Music"), "表上可能全大写");
        assert!(is_named_folder(true, "AudioBooks", "audiobooks"));

        // 名字对但它是文件：不能当成目录，否则列目录那一步直接报错
        assert!(!is_named_folder(false, "Music", "Music"));
        // 是目录但名字不对：那是别的目录
        assert!(!is_named_folder(true, "Podcasts", "Music"));
        assert!(!is_named_folder(true, "Music2", "Music"), "前缀相同不算");
        assert!(!is_named_folder(false, "Podcasts", "Music"));
    }

    #[test]
    fn 删除清单大小写不敏感且只认文件() {
        let want = wanted_set(&["晴天.MP3".to_string()]);
        assert!(should_delete("晴天.mp3", true, &want));
        assert!(!should_delete("晴天.mp3", false, &want), "同名目录不能碰");
        assert!(!should_delete("阴天.mp3", true, &want));
        assert!(wanted_set(&[]).is_empty());
    }
}

/// 挑存储时要看的几项事实。
#[derive(Clone, Copy, Debug)]
pub(crate) struct StorageFacts {
    pub writable: bool,
    /// 内部存储或可移动存储（MTP 说的 RAM 类）。带 SD 卡的表上会同时出现两类。
    pub ram_like: bool,
    pub free: u64,
}

/// 挑存储的规矩，两个后端共用一份：可写优先，其次 RAM 类，最后比剩余空间。
///
/// 只读的**不当场排除**，只排在后面：真遇上「所有存储都报只读」的固件，
/// 提前报「没有可写空间」和等写入时再失败没有区别，但后者给的错误更接近真因。
/// 并列时取靠前那台，保证同一块表每次跑出来一样。
pub(crate) fn pick_storage_index(facts: &[StorageFacts]) -> Option<usize> {
    let key = |f: &StorageFacts| (f.writable, f.ram_like, f.free);
    let mut best: Option<(usize, (bool, bool, u64))> = None;
    for (i, f) in facts.iter().enumerate() {
        let k = key(f);
        if best.is_none_or(|(_, bk)| k > bk) {
            best = Some((i, k));
        }
    }
    best.map(|(i, _)| i)
}

/// 后端的选择结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    #[cfg(feature = "libmtp")]
    LibMtp,
    Pure,
}

/// 把 `FERRY_MTP_BACKEND` 的值翻成后端。默认 pure——2026-11-30 真表上读、写
/// 两条都验过一致（见 examples/pure_write_test.rs），它零系统依赖，
/// 也不会往 stderr 打英文日志。
///
/// 显式写 `libmtp` 可以退回老路（万一某个固件 pure 不认）——**前提是编进了
/// `libmtp` feature**。没编进来时写了也安全退回 pure，不让用户卡住。
/// 没设、拼错、写了不认识的值，都走默认的 pure——不该因为拼错一个词就走不了。
/// 大小写不敏感：环境变量随手写成 `PURE` 也得认。
#[cfg_attr(not(feature = "libmtp"), allow(unused_variables))]
fn backend_from(value: Option<&str>) -> Backend {
    #[cfg(feature = "libmtp")]
    if matches!(value, Some(v) if v.eq_ignore_ascii_case("libmtp")) {
        return Backend::LibMtp;
    }
    Backend::Pure
}

/// 按环境变量挑后端。
pub fn open_device_backend() -> Box<dyn MusicDevice> {
    let value = std::env::var("FERRY_MTP_BACKEND").ok();
    match backend_from(value.as_deref()) {
        Backend::Pure => Box::new(PureDevice),
        #[cfg(feature = "libmtp")]
        Backend::LibMtp => Box::new(LibMtpDevice),
    }
}

/// 供界面使用的便捷函数：读手表状态，失败时给出可读信息而不是 panic。
pub fn probe(device: &dyn MusicDevice) -> std::result::Result<DeviceInfo, String> {
    device.info().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb<'a>(vid: u16, pid: u16, vendor: Option<&'a str>, product: Option<&'a str>) -> UsbId<'a> {
        UsbId {
            vendor_id: vid,
            product_id: pid,
            vendor,
            product,
        }
    }

    #[test]
    fn 手机排在前面也不把歌传进手机() {
        // 真事：Mac 上同时插着安卓手机和手表时，枚举到的第一台常常是手机。
        let list = [
            usb(0x04e8, 0x6860, Some("Samsung"), Some("Galaxy S21")),
            usb(GARMIN_VID, 0x0003, Some("Garmin"), Some("Forerunner 955")),
        ];
        assert_eq!(find_garmin(&list), Some(1));
    }

    #[test]
    fn 只报厂商号也认得出来() {
        // 有些固件不给厂商名和型号，只有厂商号。
        let list = [usb(GARMIN_VID, 0x0003, None, None)];
        assert_eq!(find_garmin(&list), Some(0));
    }

    #[test]
    fn 厂商名大小写不影响() {
        let list = [usb(0x1234, 0x5678, Some("GARMIN"), Some("Venu 3"))];
        assert_eq!(find_garmin(&list), Some(0));
    }

    #[test]
    fn 型号名里带佳明也认() {
        let list = [usb(0x1234, 0x5678, Some("Unknown"), Some("Garmin Fenix 7"))];
        assert_eq!(find_garmin(&list), Some(0));
    }

    #[test]
    fn 只有手机的时候不许瞎猜() {
        let list = [usb(0x04e8, 0x6860, Some("Samsung"), Some("Galaxy S21"))];
        assert_eq!(find_garmin(&list), None);
    }

    #[test]
    fn 两台佳明取第一台保证结果稳定() {
        let list = [
            usb(GARMIN_VID, 0x0001, Some("Garmin"), Some("Fenix 7")),
            usb(GARMIN_VID, 0x0002, Some("Garmin"), Some("Forerunner 955")),
        ];
        assert_eq!(find_garmin(&list), Some(0));
    }

    #[test]
    fn 没插东西时既不挑人也不念空话() {
        assert_eq!(find_garmin(&[]), None);
        assert!(describe_usb(&[]).is_none(), "没插东西不该念一串空话");
    }

    #[test]
    fn 认不出时把看到的设备说清楚() {
        let list = [
            usb(0x04e8, 0x6860, Some("Samsung"), Some("Galaxy S21")),
            usb(0x05ac, 0x12a8, None, None),
        ];
        let s = describe_usb(&list).expect("有设备就该给清单");
        assert!(s.contains("04e8:6860"), "{s}");
        assert!(s.contains("Galaxy S21"), "{s}");
        assert!(s.contains("没报型号"), "没型号也要说清楚，别留空：{s}");
    }

    fn facts(writable: bool, ram_like: bool, free: u64) -> StorageFacts {
        StorageFacts {
            writable,
            ram_like,
            free,
        }
    }

    #[test]
    fn 只读的空间再大也排在后面() {
        let list = [facts(false, true, 1000), facts(true, true, 10)];
        assert_eq!(pick_storage_index(&list), Some(1));
    }

    #[test]
    fn 内部存储优先于外部卡片() {
        // 卡片可能被拔掉、可能格式不对，能写内部就别赌卡片。
        let list = [facts(true, false, 100_000), facts(true, true, 1_000)];
        assert_eq!(pick_storage_index(&list), Some(1));
    }

    #[test]
    fn 同类里挑剩余空间大的() {
        let list = [facts(true, true, 10), facts(true, true, 900)];
        assert_eq!(pick_storage_index(&list), Some(1));
    }

    #[test]
    fn 全只读也要挑一台而不是当场说没空间() {
        // 老路（libmtp）就是这个行为：挑一台，让写入那一步报真正的原因。
        let list = [facts(false, true, 5), facts(false, true, 7)];
        assert_eq!(pick_storage_index(&list), Some(1));
    }

    #[test]
    fn 并列时取靠前那台() {
        let list = [facts(true, true, 100), facts(true, true, 100)];
        assert_eq!(
            pick_storage_index(&list),
            Some(0),
            "同一块表每次跑要给出同一台"
        );
    }

    #[test]
    fn 一个存储都没有就老实说没有() {
        assert_eq!(pick_storage_index(&[]), None);
    }

    #[test]
    fn 不设环境变量就走纯rust() {
        // 2026-11-30 真表读写都验过，pure 是默认；libmtp 只是显式退路。
        assert_eq!(backend_from(None), Backend::Pure);
    }

    #[test]
    fn 大小写都认() {
        assert_eq!(backend_from(Some("pure")), Backend::Pure);
        assert_eq!(backend_from(Some("PURE")), Backend::Pure);
        assert_eq!(backend_from(Some("Pure")), Backend::Pure);
        #[cfg(feature = "libmtp")]
        {
            assert_eq!(backend_from(Some("libmtp")), Backend::LibMtp);
            assert_eq!(backend_from(Some("LIBMTP")), Backend::LibMtp);
            assert_eq!(backend_from(Some("LibMtp")), Backend::LibMtp);
        }
        #[cfg(not(feature = "libmtp"))]
        {
            // 没编进 libmtp 时，写了也安全退回 pure，不让用户卡住。
            assert_eq!(backend_from(Some("libmtp")), Backend::Pure);
        }
    }

    #[test]
    fn 拼错一个词退回默认而不是报错() {
        // 少一个字母、多了个空格、写了不认识的值——都当成没设置，走 pure。
        for v in ["pur", "pure ", " mtp", "mtp", ""] {
            assert_eq!(
                backend_from(Some(v)),
                Backend::Pure,
                "「{v}」该退回默认的 pure，不该让用户因为拼错就走不了路"
            );
        }
    }

    #[test]
    fn 同一份内容算出同一个哈希() {
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut tmp, b"ferry").unwrap();
        let a = hash_local_file(tmp.path()).expect("文件在，该算得出来");
        let b = hash_local_file(tmp.path()).expect("文件在，该算得出来");
        assert_eq!(a, b, "同样的字节必须算出同样的哈希，否则读回校验永远对不上");
    }

    #[test]
    fn 改一个字节哈希就变() {
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut tmp, b"ferry").unwrap();
        let before = hash_local_file(tmp.path()).unwrap();
        std::io::Write::write_all(&mut tmp, b"!").unwrap();
        let after = hash_local_file(tmp.path()).unwrap();
        assert_ne!(before, after, "内容变了哈希没变，等于校验形同虚设");
    }

    #[test]
    fn 文件不在就返回空而不是瞎给一个() {
        // 返回 Some 会让上传那层以为「本地这份是对的」，然后拿它当基准去比对。
        assert!(hash_local_file(std::path::Path::new("/tmp/ferry-没有这个文件")).is_none());
    }
}
