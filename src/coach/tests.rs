use super::*;
use crate::activity::model::{Activity, SourceKind, Sport, Summary, TrackPoint};
use chrono::{Duration as ChronoDuration, NaiveDate, TimeZone, Utc};
use std::path::PathBuf;

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap_or_else(|| panic!("bad test date"))
}

fn act(
    start: chrono::DateTime<Utc>,
    sport: Sport,
    seconds: u32,
    meters: f64,
    avg: Option<u8>,
    max: Option<u8>,
) -> Activity {
    Activity {
        start,
        sport,
        points: Vec::<TrackPoint>::new(),
        summary: Summary {
            duration_secs: Some(seconds),
            distance_m: Some(meters),
            avg_heart_rate: avg,
            max_heart_rate: max,
            ..Summary::default()
        },
        source: PathBuf::from("test.fit"),
        kind: SourceKind::Fit,
    }
}

#[test]
fn vdot_五公里二十五分钟约等于三十八点三() {
    let got = vdot(5_000.0, 25.0 * 60.0).unwrap_or_else(|| panic!("should compute"));
    assert!(
        (got - 38.3).abs() < 0.1,
        " Daniels 表上 5km 25:00 ≈ 38.3，实际 {got}"
    );
}

#[test]
fn vdot_同配速十公里对应更高分数() {
    let short = vdot(5_000.0, 25.0 * 60.0).unwrap_or_else(|| panic!("should compute"));
    let long = vdot(10_000.0, 50.0 * 60.0).unwrap_or_else(|| panic!("should compute"));
    assert!(long > short, "同样的配速维持更久，要求的天花板更高");
}

#[test]
fn vdot_拒绝没有意义的输入() {
    assert_eq!(vdot(0.0, 600.0), None);
    assert_eq!(vdot(5_000.0, 0.0), None);
    assert_eq!(vdot(-5_000.0, 600.0), None);
    assert_eq!(vdot(100.0, 600.0), None);
    assert_eq!(vdot(100_000.0, 600.0), None);
    assert_eq!(vdot(5_000.0, 10.0), None);
    assert_eq!(vdot(f64::NAN, 600.0), None);
}

#[test]
fn 常量负荷四十二天后_ctl_接近百分之六十三() {
    let base = day(2026, 1, 1);
    let loads: Vec<DailyLoad> = (0..42)
        .map(|i| DailyLoad {
            day: base + ChronoDuration::days(i),
            load: 100.0,
        })
        .collect();
    let state = ewma_loads(&loads, base + ChronoDuration::days(41));
    assert!(
        (state.ctl - 63.2).abs() < 0.1,
        "42 天常量负荷 CTL 应收敛到 100*(1-e^-1)，实际 {}",
        state.ctl
    );
    assert!(
        (state.atl - 99.7).abs() < 0.1,
        "ATL 的 7 天常数早已收敛，实际 {}",
        state.atl
    );
}

#[test]
fn 常量负荷七天后_atl_和_ctl_拉开差距() {
    let base = day(2026, 1, 1);
    let loads: Vec<DailyLoad> = (0..7)
        .map(|i| DailyLoad {
            day: base + ChronoDuration::days(i),
            load: 100.0,
        })
        .collect();
    let state = ewma_loads(&loads, base + ChronoDuration::days(6));
    assert!((state.atl - 63.2).abs() < 0.1, "{}", state.atl);
    assert!((state.ctl - 15.4).abs() < 0.1, "{}", state.ctl);
    let ratio = state.acwr.unwrap_or_else(|| panic!("ctl positive"));
    assert!((ratio - 4.1).abs() < 0.2, "ACWR 应显著偏高，实际 {ratio}");
}

#[test]
fn 长时间没有活动会自然衰减而不是卡住() {
    let base = day(2026, 1, 1);
    let loads = [DailyLoad {
        day: base,
        load: 100.0,
    }];
    let state = ewma_loads(&loads, base + ChronoDuration::days(400));
    assert!(state.ctl < 0.001, "{}", state.ctl);
    assert!(state.atl < 0.001, "{}", state.atl);
}

#[test]
fn 同一天多条负荷累加且未来的记录不算() {
    let base = day(2026, 1, 1);
    let loads = [
        DailyLoad {
            day: base,
            load: 30.0,
        },
        DailyLoad {
            day: base,
            load: 20.0,
        },
        DailyLoad {
            day: base + ChronoDuration::days(1),
            load: 999.0,
        },
    ];
    let state = ewma_loads(&loads, base);
    let alpha = 1.0 - (-1.0 / 42.0_f64).exp();
    assert!((state.ctl - 50.0 * alpha).abs() < 1e-9, "{}", state.ctl);
}

#[test]
fn ctl_为零时_acwr_是空不是无穷() {
    assert_eq!(acwr(10.0, 0.0), None);
    assert_eq!(acwr(10.0, -1.0), None);
    assert_eq!(acwr(f64::NAN, 1.0), None);
    assert_eq!(acwr(20.0, 10.0), Some(2.0));
    // 正好等于 1e-9 门槛不算有慢性负荷（严格大于）
    assert_eq!(acwr(1.0, 1e-9), None);
}

#[test]
fn 没有心率就只按分钟记负荷() {
    let start = Utc
        .with_ymd_and_hms(2026, 1, 1, 8, 0, 0)
        .single()
        .unwrap_or_else(|| panic!("bad time"));
    let activity = act(start, Sport::Running, 3_600, 10_000.0, None, None);
    assert_eq!(load_from_activity(&activity), 60.0);
}

#[test]
fn 有心率时按简化_trimp_加权() {
    let start = Utc
        .with_ymd_and_hms(2026, 1, 1, 8, 0, 0)
        .single()
        .unwrap_or_else(|| panic!("bad time"));
    let activity = act(start, Sport::Running, 3_600, 10_000.0, Some(150), Some(180));
    let load = load_from_activity(&activity);
    assert!(
        load > 100.0 && load < 200.0,
        "简化 TRIMP 应在合理区间，实际 {load}"
    );
}

#[test]
fn 时长为零的活动不产生负荷() {
    let start = Utc
        .with_ymd_and_hms(2026, 1, 1, 8, 0, 0)
        .single()
        .unwrap_or_else(|| panic!("bad time"));
    let activity = act(start, Sport::Running, 0, 10_000.0, Some(150), Some(180));
    assert_eq!(load_from_activity(&activity), 0.0);
}

#[test]
fn 汇总只收跑步且挑近半年最好一场() {
    let base = Utc
        .with_ymd_and_hms(2026, 12, 1, 8, 0, 0)
        .single()
        .unwrap_or_else(|| panic!("bad time"));
    let good = act(base, Sport::Running, 25 * 60, 5_000.0, None, None);
    let slow = act(
        base + ChronoDuration::days(1),
        Sport::TrailRunning,
        40 * 60,
        5_000.0,
        None,
        None,
    );
    let bike = act(
        base + ChronoDuration::days(2),
        Sport::Cycling,
        60 * 60,
        40_000.0,
        None,
        None,
    );
    let old = act(
        base - ChronoDuration::days(400),
        Sport::Running,
        20 * 60,
        5_000.0,
        None,
        None,
    );
    let as_of = day(2026, 12, 10);
    let report = summarize(&[good, slow, bike, old], as_of);

    assert_eq!(
        report.activities, 3,
        "骑行不算；400 天前那场还在负荷历史里，只是不参与 VDOT 窗口"
    );
    let vdot = report.vdot.unwrap_or_else(|| panic!("has vdot"));
    assert!((vdot - 38.3).abs() < 0.1, "应挑 25:00 那场，实际 {vdot}");
    assert_eq!(report.vdot_date, Some(day(2026, 12, 1)));
    assert!(report.ctl > 0.0 && report.atl > 0.0);
}

#[test]
fn 空输入给出零值而不是报错() {
    let as_of = day(2026, 12, 13);
    let report = summarize(&[], as_of);
    assert_eq!(report.activities, 0);
    assert_eq!(report.vdot, None);
    assert_eq!(report.ctl, 0.0);
    assert_eq!(report.atl, 0.0);
    assert_eq!(report.acwr, None);
}

#[test]
fn 脏心率退回按分钟记负荷而不是算出零或虚高() {
    let start = Utc
        .with_ymd_and_hms(2026, 1, 1, 8, 0, 0)
        .single()
        .unwrap_or_else(|| panic!("bad time"));
    // avg=0：文件把空缺心率写成 0，不能进 TRIMP（r=0 会得 0，等于把这场抹掉）
    let zero_avg = act(start, Sport::Running, 600, 10_000.0, Some(0), Some(180));
    assert_eq!(load_from_activity(&zero_avg), 10.0);
    // max <= avg：最大心率不大于平均是脏数据，严格要求 max > avg
    let equal_hr = act(start, Sport::Running, 600, 10_000.0, Some(150), Some(150));
    assert_eq!(load_from_activity(&equal_hr), 10.0);
}

#[test]
fn 慢到公式给负耗氧时返回none而不是负数() {
    // 1km 走 6 小时：落在距离/时长的宽松区间内，但 Daniels 耗氧为负，
    // 输出端 value > 0 是最后一道网，不能把负数当 VDOT 返回。
    assert_eq!(vdot(1_000.0, 21_600.0), None);
}

#[test]
fn 相同成绩的两场_vdot日期保留最早那场() {
    let base = Utc
        .with_ymd_and_hms(2026, 12, 1, 8, 0, 0)
        .single()
        .unwrap_or_else(|| panic!("bad time"));
    let run1 = act(base, Sport::Running, 25 * 60, 5_000.0, None, None);
    let run2 = act(
        base + ChronoDuration::days(1),
        Sport::Running,
        25 * 60,
        5_000.0,
        None,
        None,
    );
    let report = summarize(&[run1, run2], day(2026, 12, 10));
    let vdot = report.vdot.unwrap_or_else(|| panic!("has vdot"));
    assert!((vdot - 38.3).abs() < 0.1, "{vdot}");
    assert_eq!(
        report.vdot_date,
        Some(day(2026, 12, 1)),
        "严格大于才更新，平局保留最早日期"
    );
}

#[test]
fn json_只保留两位小数且能读回() {
    let as_of = day(2026, 12, 13);
    let report = Report {
        as_of,
        activities: 1,
        vdot: Some(38.312),
        vdot_date: Some(day(2026, 12, 1)),
        ctl: 12.345,
        atl: 24.678,
        acwr: Some(2.0),
        note: "test",
    };
    let text = to_json(&report).unwrap_or_else(|_| panic!("serialize"));
    assert!(text.contains("\"ctl\":12.35"), "{text}");
    assert!(text.contains("\"vdot\":38.31"), "{text}");
    assert!(text.contains("\"as_of\":\"2026-12-13\""), "{text}");
}
