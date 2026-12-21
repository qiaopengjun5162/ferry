//! Kani 有界模型检查：连接判定状态机（纯逻辑，不碰 USB）。
//!
//! 直接 `#[path]` 引入生产模块 `src/device/attach.rs`，证明和代码是同一份；
//! 由 `scripts/kani.sh` 逐条隔离运行，结果记到 `proofs/kani_results.tsv`。
//!
//! 分工：Kani 证纯决策逻辑对所有符号输入成立（设备列表上限 3 台）；
//! 真实 USB/固件/IOKit 交互不在形式化范围内（见 `proofs/gaps.json`）。

#[path = "../src/device/attach.rs"]
mod attach;

use attach::{
    Candidate, GARMIN_MODE_PID, GARMIN_VID, GarminRank, OpenPlan, PlanError, is_garmin_mode,
    plan_scan,
};

fn any_rank() -> Option<GarminRank> {
    match kani::any::<u8>() % 4 {
        0 => Some(GarminRank::VendorId),
        1 => Some(GarminRank::VendorName),
        2 => Some(GarminRank::ProductName),
        _ => None,
    }
}

fn any_candidate() -> Candidate {
    Candidate {
        garmin_rank: any_rank(),
        product_id: kani::any::<u16>(),
        endpoint_guess_only: kani::any::<bool>(),
    }
}

/// 承诺 C1/C2：无论设备怎么排，只要返回 `Open(i)`：
/// - 下标不越界；
/// - 打开的绝不是 Garmin USB 模式（0003 或端点猜测）；
/// - 只要列表里认出了 Garmin，就一定打开的是 Garmin，绝不打开手机。
#[kani::proof]
#[kani::unwind(6)]
fn proof_open_never_garmin_usb_mode_and_never_phone() {
    let n: usize = kani::any();
    kani::assume(n <= 2);
    let devices = [any_candidate(), any_candidate()];
    let waiting: bool = kani::any();
    let time_left: bool = kani::any();

    if let Ok(OpenPlan::Open(i)) = plan_scan(&devices[..n], waiting, time_left) {
        assert!(i < n);
        assert!(!is_garmin_mode(&devices[i]));
        let has_garmin = devices[..n].iter().any(|d| d.garmin_rank.is_some());
        if has_garmin {
            assert!(devices[i].garmin_rank.is_some());
        }
    }
}

/// 承诺 C3：认不出 Garmin 且设备超过一台时必报 Ambiguous，绝不猜一台打开。
#[kani::proof]
#[kani::unwind(8)]
fn proof_ambiguous_unrecognized_never_opens() {
    let n: usize = kani::any();
    kani::assume(n >= 2);
    kani::assume(n <= 3);
    let devices = [any_candidate(), any_candidate(), any_candidate()];
    kani::assume(devices[0].garmin_rank.is_none());
    kani::assume(devices[1].garmin_rank.is_none());
    kani::assume(n <= 2 || devices[2].garmin_rank.is_none());
    let waiting: bool = kani::any();
    let time_left: bool = kani::any();

    assert_eq!(
        plan_scan(&devices[..n], waiting, time_left),
        Err(PlanError::Ambiguous)
    );
}

/// 承诺 C4：等待预算内看到 Garmin USB 模式 → Wait；预算耗尽 → 明确报
/// GarminModeNotReady，绝不 Open。
#[kani::proof]
fn proof_garmin_usb_mode_waits_then_reports_never_opens() {
    let mut device = any_candidate();
    device.garmin_rank = Some(GarminRank::VendorId);
    if kani::any::<bool>() {
        device.product_id = GARMIN_MODE_PID;
    } else {
        device.endpoint_guess_only = true;
    }
    kani::assume(is_garmin_mode(&device));
    let waiting: bool = kani::any();
    let time_left: bool = kani::any();

    let plan = plan_scan(&[device], waiting, time_left);
    if time_left {
        assert_eq!(plan, Ok(OpenPlan::WaitGarminMode));
    } else {
        assert_eq!(
            plan,
            Ok(OpenPlan::GarminModeNotReady {
                vendor_id: GARMIN_VID,
                product_id: device.product_id
            })
        );
    }
}

/// 承诺 C4 的空窗边界：等待中设备暂时消失，预算内继续 Wait，不报错也不打开。
/// 预算耗尽则 NoDevice。
#[kani::proof]
fn proof_wait_survives_empty_list_until_budget_exhausted() {
    let waiting: bool = kani::any();
    let time_left: bool = kani::any();
    let plan = plan_scan(&[], waiting, time_left);
    if waiting && time_left {
        assert_eq!(plan, Ok(OpenPlan::WaitGarminMode));
    } else {
        assert_eq!(plan, Err(PlanError::NoDevice));
    }
}

/// 承诺 C5：单台非 Garmin 模式设备总是打开它；单台 Garmin MTP 模式也打开。
#[kani::proof]
fn proof_single_ready_device_opens() {
    let mut device = any_candidate();
    if kani::any::<bool>() {
        device.garmin_rank = Some(GarminRank::VendorId);
        device.product_id = 0x50a1;
        device.endpoint_guess_only = false;
    }
    kani::assume(!is_garmin_mode(&device));
    let waiting: bool = kani::any();
    let time_left: bool = kani::any();
    assert_eq!(plan_scan(&[device], waiting, time_left), Ok(OpenPlan::Open(0)));
}
