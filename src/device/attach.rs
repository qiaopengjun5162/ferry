//! 连接判定状态机：纯函数，不碰 USB、不碰时间。
//!
//! 把「看到哪些设备 → 打开谁 / 等 Garmin 切到 MTP / 报错」抽成零依赖模型，
//! 便于穷举测试、Kani 有界模型检查，以及和 Lean 独立规格逐组合对账。
//! 生产路径在 `device::pure::open_device` 里把真实 USB 枚举喂进来。

/// 佳明的 USB 厂商号。
pub(crate) const GARMIN_VID: u16 = 0x091E;

/// 认出 Garmin 的三种依据；声明顺序就是优先级（与 `find_garmin` 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GarminRank {
    VendorId,
    VendorName,
    ProductName,
}

/// Garmin USB 模式（不是 MTP）的 product id。
pub(crate) const GARMIN_MODE_PID: u16 = 0x0003;

/// 一台设备的连接判定视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub garmin_rank: Option<GarminRank>,
    pub product_id: u16,
    /// `mtp-rs` 只是按端点布局猜的（`OpenedDescriptorScan`），不是可靠的 MTP 证据。
    pub endpoint_guess_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenPlan {
    /// 可以打开这个下标。
    Open(usize),
    /// 目前只看到 Garmin USB 模式，再等它切到 MTP。
    WaitGarminMode,
    /// 等满时间还是 Garmin USB 模式，不是 MTP。
    GarminModeNotReady { vendor_id: u16, product_id: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlanError {
    NoDevice,
    Ambiguous,
}

/// 找优先级最高的 Garmin 下标（同优先级取先出现的）。
pub(crate) fn find_garmin_ranked<I: IntoIterator<Item = Option<GarminRank>>>(
    ranks: I,
) -> Option<usize> {
    let mut best: Option<(usize, GarminRank)> = None;
    for (idx, rank) in ranks.into_iter().enumerate() {
        let Some(rank) = rank else { continue };
        let better = match best {
            None => true,
            Some((_, current)) => rank < current,
        };
        if better {
            best = Some((idx, rank));
        }
    }
    best.map(|(idx, _)| idx)
}

/// 只按「有没有认出 Garmin」和「设备总数」决定打开下标或报错。
///
/// 认不出厂商、但 USB 上只有一台设备——那就是它；两台以上又认不出来就报错：
/// 猜错会把歌传进手机的存储里。
pub(crate) fn pick_index(garmin: Option<usize>, count: usize) -> Result<usize, PlanError> {
    match garmin {
        Some(i) => Ok(i),
        None if count == 1 => Ok(0),
        None if count == 0 => Err(PlanError::NoDevice),
        None => Err(PlanError::Ambiguous),
    }
}

/// 是不是还没切到 MTP 的 Garmin USB 模式。
///
/// product id `0003` 就是 Garmin 模式；另外 `mtp-rs` 的 `OpenedDescriptorScan`
/// 只是按 bulk/interrupt 端点猜的，对 Garmin 不算 MTP 就绪（真 MTP 模式会
/// 匹配标准类或 interface 字符串 "MTP"）。
pub(crate) fn is_garmin_mode(c: &Candidate) -> bool {
    c.garmin_rank == Some(GarminRank::VendorId)
        && (c.product_id == GARMIN_MODE_PID || c.endpoint_guess_only)
}

/// 连接决策：对一次设备列表枚举给出「打开谁 / 继续等 / 报告 Garmin 模式」。
///
/// `waiting` 表示已经在等 Garmin 切模式，`time_left` 表示等待预算还没用完。
pub(crate) fn plan_scan(
    devices: &[Candidate],
    waiting: bool,
    time_left: bool,
) -> Result<OpenPlan, PlanError> {
    if devices.is_empty() && waiting && time_left {
        return Ok(OpenPlan::WaitGarminMode);
    }
    let idx = pick_index(
        find_garmin_ranked(devices.iter().map(|d| d.garmin_rank)),
        devices.len(),
    )?;
    let pick = &devices[idx];
    if is_garmin_mode(pick) {
        if time_left {
            Ok(OpenPlan::WaitGarminMode)
        } else {
            Ok(OpenPlan::GarminModeNotReady {
                vendor_id: GARMIN_VID,
                product_id: pick.product_id,
            })
        }
    } else {
        Ok(OpenPlan::Open(idx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GarminRank::{ProductName, VendorId, VendorName};

    fn dev(rank: Option<GarminRank>, product_id: u16, endpoint_guess_only: bool) -> Candidate {
        Candidate {
            garmin_rank: rank,
            product_id,
            endpoint_guess_only,
        }
    }

    #[test]
    fn garmin_usb_mode不是mtp就绪() {
        // 0003：就是 Garmin USB 模式，不管匹配原因
        assert!(is_garmin_mode(&dev(Some(VendorId), 0x0003, false)));
        assert!(is_garmin_mode(&dev(Some(VendorId), 0x0003, true)));
        // 50a1 但只是端点布局猜的，也不算就绪
        assert!(is_garmin_mode(&dev(Some(VendorId), 0x50a1, true)));
        // 50a1 且有可靠 MTP 证据：就绪
        assert!(!is_garmin_mode(&dev(Some(VendorId), 0x50a1, false)));
        // 按厂商名/产品名认出的不算 Garmin USB 模式
        assert!(!is_garmin_mode(&dev(Some(VendorName), 0x0003, true)));
        assert!(!is_garmin_mode(&dev(Some(ProductName), 0x0003, true)));
        // 不是 Garmin 的设备
        assert!(!is_garmin_mode(&dev(None, 0x0003, true)));
    }

    #[test]
    fn 按优先级挑garmin同优先级取先出现的() {
        assert_eq!(
            find_garmin_ranked([Some(ProductName), Some(VendorName), Some(VendorId)]),
            Some(2)
        );
        assert_eq!(
            find_garmin_ranked([Some(VendorName), None, Some(VendorName)]),
            Some(0)
        );
        assert_eq!(find_garmin_ranked([None, None]), None);
    }

    #[test]
    fn 挑选下标的三条规矩() {
        assert_eq!(pick_index(Some(1), 2), Ok(1));
        assert_eq!(pick_index(None, 1), Ok(0));
        assert_eq!(pick_index(None, 0), Err(PlanError::NoDevice));
        assert_eq!(pick_index(None, 2), Err(PlanError::Ambiguous));
    }

    /// 穷举「手表 + 手机 / 相机 / 未知设备」的所有排列组合，验证连接状态机的
    /// 三条硬不变量：
    /// 1. 永远不把 Garmin USB 模式（0003 或端点猜测）当 MTP 打开；
    /// 2. 有真正 MTP 手表时只打开手表，不打开别的设备；
    /// 3. 认不出厂商且有不只一台设备时宁可报错，也不猜一台打开。
    #[test]
    fn 连接决策状态机穷举所有设备组合() {
        let phone = dev(None, 0x6860, false);
        let camera = dev(None, 0x0001, false);
        let unknown = dev(None, 0x5678, true);
        let garmin_usb = dev(Some(VendorId), GARMIN_MODE_PID, true);
        let garmin_guess_only = dev(Some(VendorId), 0x50a1, true);
        let garmin_mtp = dev(Some(VendorId), 0x50a1, false);
        let rest = [phone, camera, unknown];

        for garmin in [
            None,
            Some(garmin_usb),
            Some(garmin_guess_only),
            Some(garmin_mtp),
        ] {
            for len in 0..=2usize {
                for mut code in 0..rest.len().pow(len as u32) {
                    let mut base = Vec::new();
                    for _ in 0..len {
                        base.push(rest[code % rest.len()]);
                        code /= rest.len();
                    }
                    for pos in 0..=base.len() {
                        let mut list = base.clone();
                        if let Some(g) = garmin {
                            list.insert(pos, g);
                        }

                        let with_time = plan_scan(&list, false, true);
                        match garmin {
                            Some(g) if is_garmin_mode(&g) => {
                                assert_eq!(
                                    with_time.unwrap(),
                                    OpenPlan::WaitGarminMode,
                                    "{list:?}"
                                );
                                assert_eq!(
                                    plan_scan(&list, false, false).unwrap(),
                                    OpenPlan::GarminModeNotReady {
                                        vendor_id: GARMIN_VID,
                                        product_id: g.product_id
                                    },
                                    "{list:?}"
                                );
                            }
                            Some(_) => {
                                assert_eq!(with_time.unwrap(), OpenPlan::Open(pos), "{list:?}");
                            }
                            None => {
                                if list.is_empty() || list.len() > 1 {
                                    assert!(
                                        with_time.is_err(),
                                        "没有表且 {} 台设备应报错: {with_time:?}",
                                        list.len()
                                    );
                                } else {
                                    assert_eq!(with_time.unwrap(), OpenPlan::Open(0), "{list:?}");
                                }
                            }
                        }

                        if let Ok(OpenPlan::Open(i)) = plan_scan(&list, false, true) {
                            assert!(
                                !is_garmin_mode(&list[i]),
                                "Garmin USB 模式绝不能被打开: {list:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn 等待期间从garmin_usb切到mtp后自动打开() {
        let usb = dev(Some(VendorId), GARMIN_MODE_PID, true);
        let mtp = dev(Some(VendorId), 0x50a1, false);
        let empty: [Candidate; 0] = [];
        assert_eq!(
            plan_scan(&[usb], false, true).unwrap(),
            OpenPlan::WaitGarminMode
        );
        assert_eq!(
            plan_scan(&empty, true, true).unwrap(),
            OpenPlan::WaitGarminMode
        );
        assert_eq!(plan_scan(&[mtp], true, true).unwrap(), OpenPlan::Open(0));
        assert_eq!(
            plan_scan(&[usb], true, false).unwrap(),
            OpenPlan::GarminModeNotReady {
                vendor_id: GARMIN_VID,
                product_id: GARMIN_MODE_PID
            }
        );
    }

    fn outcome_code(plan: Result<OpenPlan, PlanError>) -> String {
        match plan {
            Ok(OpenPlan::Open(i)) => format!("open:{i}"),
            Ok(OpenPlan::WaitGarminMode) => "wait".into(),
            Ok(OpenPlan::GarminModeNotReady { product_id, .. }) => {
                format!("notready:{product_id}")
            }
            Err(PlanError::NoDevice) => "err:nodevice".into(),
            Err(PlanError::Ambiguous) => "err:ambiguous".into(),
        }
    }

    fn parse_devices(s: &str) -> Vec<Candidate> {
        if s == "-" {
            return Vec::new();
        }
        s.split(';')
            .map(|token| {
                let mut parts = token.split(':');
                let rank = match parts.next().expect("rank") {
                    "V" => Some(VendorId),
                    "N" => Some(VendorName),
                    "P" => Some(ProductName),
                    "O" => None,
                    other => panic!("未知 rank: {other}"),
                };
                let product_id: u16 = parts.next().expect("pid").parse().expect("pid 数字");
                let guess: u16 = parts.next().expect("guess").parse().expect("guess 数字");
                Candidate {
                    garmin_rank: rank,
                    product_id,
                    endpoint_guess_only: guess == 1,
                }
            })
            .collect()
    }

    /// Lean 独立规格与 Rust 实现逐组合对账：表由 `lake exe parity` 生成，
    /// 这里逐行用 Rust 的 `plan_scan` 重算，必须完全一致。
    #[test]
    fn lean独立规格与rust实现逐组合对账() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("formal/connection/parity_table.csv");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "缺对账表 {}：先 `cd formal/connection && lake exe parity > parity_table.csv`（{e}）",
                path.display()
            )
        });
        let mut checked = 0usize;
        for line in text.lines().skip(1) {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split(',').collect();
            assert_eq!(parts.len(), 4, "表行格式不对: {line}");
            let waiting: bool = parts[0].parse().expect("waiting 非 bool");
            let time_left: bool = parts[1].parse().expect("time_left 非 bool");
            let devices = parse_devices(parts[2]);
            let lean_outcome = parts[3];
            let rust_outcome = outcome_code(plan_scan(&devices, waiting, time_left));
            assert_eq!(rust_outcome, lean_outcome, "规格与实现不一致 @ {line}");
            checked += 1;
        }
        assert_eq!(checked, 228, "对账表应有 (1+7+49)*4 = 228 组组合");
    }
}
