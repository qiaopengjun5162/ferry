//! 系统层面看一眼 USB。
//!
//! MTP 只会说「没找到手表」，但「没找到」至少有三种完全不同的原因，
//! 要做的动作也完全不同：换线 / 让表进传输模式 / 退掉占用设备的程序。
//! 分不清就会让人反复插拔同一根充电线。
//!
//! 只信 `ioreg`：实测这台机器上 `system_profiler SPUSBDataType` 即使插着
//! Forerunner 265 也返回空，拿它做判断会把人引到错的方向。

use std::process::Command;

/// 系统看到的 USB 情况，能得出什么结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 电脑上一个 USB 设备都没有：线只供电，或者插头插在充电器上
    NoDevice,
    /// 认到了别的 USB 设备，但没有佳明：表没进「文件传输」模式
    OtherDevicesOnly,
    /// 佳明在，但 MTP 读不开：多半被桌面程序占着
    GarminPresent,
    /// 读不到（不是 macOS，或命令没跑起来）
    Unknown,
}

/// 佳明的 USB 厂商号 0x091e，IORegistry 里是十进制 2334。
const GARMIN_VENDOR_DEC: &str = "\"idVendor\" = 2334";

/// 数一数系统认到了几个 USB 设备。
///
/// 只数设备节点，不数根节点和 USB 控制器——控制器一直有 3 个，
/// 把它们算进来会让「一个都没插」看起来像「插了三个」。
fn device_count(listing: &str) -> usize {
    listing
        .lines()
        .filter(|l| {
            l.contains("class IOUSBHostDevice")
                // 老系统的类名没有 Host 这一段
                || l.contains("class IOUSBDevice")
        })
        .count()
}

/// 根据系统列出的 USB 树，判断卡在哪一步。
pub fn diagnose(listing: &str) -> Verdict {
    if listing.trim().is_empty() {
        return Verdict::Unknown;
    }
    if device_count(listing) == 0 {
        return Verdict::NoDevice;
    }
    if listing.contains(GARMIN_VENDOR_DEC) {
        Verdict::GarminPresent
    } else {
        Verdict::OtherDevicesOnly
    }
}

/// 问一句系统：现在插着什么 USB 设备。
///
/// 命令失败时 stdout 是空的，`diagnose("")` 自然落到 Unknown，
/// 所以这里不必再单独判一次退出码——少一个分支，就少一处测不到的地方。
pub fn scan() -> Verdict {
    scan_with(|| {
        let out = Command::new("ioreg")
            .args(["-p", "IOUSB", "-l", "-w", "0"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    })
}

/// 把「真的去跑命令」这一步抽出来，好让判断本身能被测试咬住。
/// `read` 返回 None 表示读不到（命令没装、没权限、不是 macOS）。
fn scan_with(read: impl FnOnce() -> Option<String>) -> Verdict {
    if !cfg!(target_os = "macos") {
        return Verdict::Unknown;
    }
    match read() {
        Some(text) => diagnose(&text),
        None => Verdict::Unknown,
    }
}

/// 一句话说清「该做什么」。None 表示没什么可补充的，交给原来的提示。
pub fn advice(v: Verdict) -> Option<&'static str> {
    match v {
        Verdict::NoDevice => Some(
            "电脑上一个 USB 设备都没看到 —— 这根线多半只能充电，或者插头插在充电器上。\
             换一根能传数据的线（手机数据线也行）再试一次。",
        ),
        Verdict::OtherDevicesOnly => Some(
            "电脑认到别的 USB 设备了，但没有佳明 —— 手表还没进「文件传输」模式。\
             插上后看表盘，弹窗选「允许」；没弹窗就下拉通知栏点「文件传输」。",
        ),
        Verdict::GarminPresent => Some(
            "手表已经连上电脑了，但系统读不开 —— 多半是佳明桌面程序（Garmin Express）\
             占着设备，退掉它再跑一次。",
        ),
        Verdict::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三个 USB 控制器一直挂着，它们是背景噪音，不是设备
    const ONLY_CONTROLLERS: &str = "\
+-o Root  <class IORegistryEntry, id 0x1>
  +-o AppleT8112USBXHCI@01000000  <class AppleT8112USBXHCI, id 0x3bc>
  +-o AppleT8112USBXHCI@00000000  <class AppleT8112USBXHCI, id 0x36a>
  +-o AppleT8112USBXHCI@02000000  <class AppleT8112USBXHCI, id 0x3b0>
";

    #[test]
    fn 只有控制器时算一个设备都没有() {
        assert_eq!(diagnose(ONLY_CONTROLLERS), Verdict::NoDevice);
    }

    #[test]
    fn 读不到系统信息时不瞎猜() {
        assert_eq!(diagnose(""), Verdict::Unknown);
        assert_eq!(diagnose("   \n"), Verdict::Unknown);
    }

    #[test]
    fn 有别的设备但没佳明说明表没进传输模式() {
        let listing = "\
  +-o IOUSBHostDevice@01100000  <class IOUSBHostDevice, id 0x1>
        \"idVendor\" = 1921
";
        assert_eq!(diagnose(listing), Verdict::OtherDevicesOnly);
    }

    #[test]
    fn 佳明在时用厂商号认出来() {
        // 这块表的 IORegistry 里没有产品名字符串（iProduct = 0），
        // 厂商与型号只能从 idVendor / idProduct 读，所以必须认数字。
        let listing = "\
    +-o IOUSBHostDevice@02100000  <class IOUSBHostDevice, id 0x100056226>
          \"idProduct\" = 20641
          \"idVendor\" = 2334
";
        assert_eq!(diagnose(listing), Verdict::GarminPresent);
    }

    #[test]
    fn 插着集线器又有佳明时仍算佳明在() {
        let listing = "\
    +-o IOUSBHostDevice@01100000  <class IOUSBHostDevice, id 0x1>
          \"idVendor\" = 1921
    +-o IOUSBHostDevice@02100000  <class IOUSBHostDevice, id 0x2>
          \"idVendor\" = 2334
";
        assert_eq!(diagnose(listing), Verdict::GarminPresent);
    }

    #[test]
    fn 读不到系统信息时说不知道而不是猜() {
        // ioreg 没装、没权限、超时——都走这一条
        assert_eq!(scan_with(|| None), Verdict::Unknown);
    }

    #[test]
    fn 读到什么就按什么判断() {
        // 这一步同时咬住两件事：非 macOS 的早退分支，和「读到文本就交给 diagnose」
        assert_eq!(
            scan_with(|| Some(
                "+-o IOUSBHostDevice@1  <class IOUSBHostDevice, id 0x1>\n \"idVendor\" = 2334"
                    .into()
            )),
            Verdict::GarminPresent
        );
        assert_eq!(
            scan_with(|| Some(ONLY_CONTROLLERS.into())),
            Verdict::NoDevice
        );
    }

    #[test]
    fn 每种结论都要有一句能直接照做的话() {
        for v in [
            Verdict::NoDevice,
            Verdict::OtherDevicesOnly,
            Verdict::GarminPresent,
        ] {
            let a = advice(v).unwrap_or_default();
            assert!(a.len() > 15, "{v:?} 的提示太短，等于没说：{a}");
        }
        // 读不到系统信息时不许瞎猜，留给原来的通用提示
        assert!(advice(Verdict::Unknown).is_none());
    }
}
