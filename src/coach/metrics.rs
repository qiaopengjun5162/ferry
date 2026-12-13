//! 训练负荷与跑力：ACWR / CTL / ATL / VDOT。
//!
//! 全部是纯函数，输入只有活动数据和调用方明确给的日期，
//! 不读系统时间、不读环境、不联网。这样同一批记录永远算出同一个数，
//! 才能写进测试、也才能拿去形式化验证。
//!
//! 公式来源写在这里，免得以后有人「顺手改一下系数」：
//! - CTL / ATL：对每日负荷做指数加权，时间常数 42 天 / 7 天。
//!   `next = prev * exp(-1/tau) + load * (1 - exp(-1/tau))`。
//! - 负荷：优先用简化 TRIMP（平均心率 / 最大心率），缺心率就按分钟记。
//!   两种口径不能混着比；`Report` 的 note 会说明这次用的是什么。
//! - VDOT：Daniels–Gilbert (1979)
//!   `VO2 = -4.60 + 0.182258*v + 0.000104*v^2`（v 单位米/分），
//!   `F = 0.8 + 0.1894393*e^(-0.012778*t) + 0.2989558*e^(-0.193261*t)`（t 单位分），
//!   `VDOT = VO2 / F`。这是**表现分数**，不是实验室测的 VO2max。

use crate::activity::model::{Activity, Sport};
use chrono::NaiveDate;
use serde::Serialize;
use std::collections::BTreeMap;

/// 一天的负荷。日期用活动开始时间的 UTC 日期，跨时区不在这儿猜。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DailyLoad {
    pub day: NaiveDate,
    pub load: f64,
}

/// 一次计算的结果。`acwr` 为 `None` 表示 CTL 还是 0，别把无穷大喂给模型。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LoadState {
    pub ctl: f64,
    pub atl: f64,
    pub acwr: Option<f64>,
}

/// 喂给 AI 的一小包数。只放确定值，不放轨迹、不放解释。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub as_of: NaiveDate,
    /// 参与计算的跑步次数（其他项目不进来）
    pub activities: usize,
    /// 近 180 天最好的一场 VDOT
    pub vdot: Option<f64>,
    pub vdot_date: Option<NaiveDate>,
    pub ctl: f64,
    pub atl: f64,
    pub acwr: Option<f64>,
    pub note: &'static str,
}

const CTL_TAU: f64 = 42.0;
const ATL_TAU: f64 = 7.0;
const VDOT_WINDOW_DAYS: i64 = 180;

const REPORT_NOTE: &str = "CTL/ATL 按 42/7 天指数加权；负荷优先用简化 TRIMP（平均心率/最大心率），缺心率按分钟记；VDOT 用 Daniels-Gilbert 公式取近 180 天最好一场，是表现分数不是 VO2max。";

/// ACWR = 急性负荷 / 慢性负荷。CTL 为 0 时没有比值可说。
pub fn acwr(atl: f64, ctl: f64) -> Option<f64> {
    if ctl.is_finite() && ctl > 1e-9 && atl.is_finite() {
        Some(atl / ctl)
    } else {
        None
    }
}

/// 从一批每日负荷算 CTL / ATL / ACWR。
///
/// 没有活动的日子按负荷 0 处理，但不用一天天循环：两次有负荷的日子之间
/// 直接乘 `exp(-gap/tau)`，结果一样，也不会因为 `as_of` 隔了很多年而卡住。
/// 同一天多条记录会累加；`as_of` 之后的记录直接忽略。
pub fn ewma_loads(loads: &[DailyLoad], as_of: NaiveDate) -> LoadState {
    let mut by_day: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    for item in loads {
        if item.day <= as_of && item.load.is_finite() && item.load > 0.0 {
            *by_day.entry(item.day).or_insert(0.0) += item.load;
        }
    }

    let Some((&first, _)) = by_day.iter().next() else {
        return LoadState {
            ctl: 0.0,
            atl: 0.0,
            acwr: None,
        };
    };

    let decay_c = (-1.0 / CTL_TAU).exp();
    let decay_a = (-1.0 / ATL_TAU).exp();
    let alpha_c = 1.0 - decay_c;
    let alpha_a = 1.0 - decay_a;

    let mut ctl = 0.0;
    let mut atl = 0.0;
    let mut last = first;
    for (day, load) in &by_day {
        let gap = (*day - last).num_days().max(0) as f64;
        ctl *= decay_c.powf(gap);
        atl *= decay_a.powf(gap);
        ctl += alpha_c * load;
        atl += alpha_a * load;
        last = *day;
    }

    let tail = (as_of - last).num_days().max(0) as f64;
    ctl *= decay_c.powf(tail);
    atl *= decay_a.powf(tail);

    LoadState {
        ctl,
        atl,
        acwr: acwr(atl, ctl),
    }
}

/// 一次活动的负荷。
///
/// 有平均心率和最大心率时用简化 TRIMP：`分钟 * 0.64 * r * e^(1.92r)`，
/// `r = 平均心率 / 最大心率`。缺任一心率就只记分钟数——不猜静息心率，
/// 也不猜手套没记到的强度。
pub fn load_from_activity(activity: &Activity) -> f64 {
    let minutes = f64::from(activity.duration_secs()) / 60.0;
    if !minutes.is_finite() || minutes <= 0.0 {
        return 0.0;
    }
    match (
        activity.summary.avg_heart_rate,
        activity.summary.max_heart_rate,
    ) {
        (Some(avg), Some(max)) if avg > 0 && max > avg => {
            let r = f64::from(avg) / f64::from(max);
            minutes * 0.64 * r * (1.92 * r).exp()
        }
        _ => minutes,
    }
}

/// 从一次跑步的成绩算 VDOT。距离 1km–50km、时长 3 分钟–6 小时之外返回
/// `None`：那个区间的公式没有意义，硬算出来的数会骗人。
pub fn vdot(distance_m: f64, duration_secs: f64) -> Option<f64> {
    if !distance_m.is_finite()
        || !duration_secs.is_finite()
        || !(1_000.0..=50_000.0).contains(&distance_m)
        || !(180.0..=21_600.0).contains(&duration_secs)
    {
        return None;
    }

    let minutes = duration_secs / 60.0;
    let v = distance_m / minutes;
    let oxygen_cost = -4.60 + 0.182258 * v + 0.000104 * v * v;
    let fraction =
        0.8 + 0.1894393 * (-0.012778 * minutes).exp() + 0.2989558 * (-0.193261 * minutes).exp();
    if fraction <= 0.0 {
        return None;
    }
    let value = oxygen_cost / fraction;
    if value.is_finite() && value > 0.0 {
        Some(value)
    } else {
        None
    }
}

fn is_run(activity: &Activity) -> bool {
    matches!(
        activity.sport,
        Sport::Running | Sport::TrailRunning | Sport::TreadmillRunning
    )
}

fn best_vdot(activities: &[Activity], as_of: NaiveDate) -> Option<(f64, NaiveDate)> {
    let mut best: Option<(f64, NaiveDate)> = None;
    for activity in activities.iter().filter(|a| is_run(a)) {
        let day = activity.start.date_naive();
        let age = (as_of - day).num_days();
        if !(0..=VDOT_WINDOW_DAYS).contains(&age) {
            continue;
        }
        let Some(value) = vdot(activity.distance_m(), f64::from(activity.duration_secs())) else {
            continue;
        };
        if best.is_none_or(|(current, _)| value > current) {
            best = Some((value, day));
        }
    }
    best
}

/// 把一批活动压成给模型的一小包数。只收跑步，只看 `as_of` 及以前的数据。
pub fn summarize(activities: &[Activity], as_of: NaiveDate) -> Report {
    let runs: Vec<&Activity> = activities
        .iter()
        .filter(|a| is_run(a) && a.start.date_naive() <= as_of)
        .collect();
    let loads: Vec<DailyLoad> = runs
        .iter()
        .map(|a| DailyLoad {
            day: a.start.date_naive(),
            load: load_from_activity(a),
        })
        .collect();
    let state = ewma_loads(&loads, as_of);
    let best = best_vdot(activities, as_of);

    Report {
        as_of,
        activities: runs.len(),
        vdot: best.map(|(value, _)| value),
        vdot_date: best.map(|(_, day)| day),
        ctl: state.ctl,
        atl: state.atl,
        acwr: state.acwr,
        note: REPORT_NOTE,
    }
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// 紧凑 JSON：模型读起来省 token，人扫一眼也知道数从哪来。
pub fn to_json(report: &Report) -> Result<String, serde_json::Error> {
    let value = serde_json::json!({
        "as_of": report.as_of,
        "activities": report.activities,
        "vdot": report.vdot.map(round2),
        "vdot_date": report.vdot_date,
        "ctl": round2(report.ctl),
        "atl": round2(report.atl),
        "acwr": report.acwr.map(round2),
        "note": report.note,
    });
    serde_json::to_string(&value)
}
