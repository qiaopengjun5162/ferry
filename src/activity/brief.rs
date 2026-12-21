//! 把一次真实活动压成「喂给 AI 的紧凑 JSON」。
//!
//! 闭环的最后一环：Ferry 把训练计划送进表 → 人跑完 → 从表/GPX/FIT 读回真实结果 →
//! 压成几百 token 的摘要喂回 AI，AI 才能据实调整下一份计划。
//!
//! 三条铁律：
//! 1. **只写文件里真实有的值**。没有心率就写 null，绝不猜一个填上——AI 拿假数据
//!    调计划比拿不到数据更糟。
//! 2. **紧凑优先**。默认不导完整 GPS（几万点撑爆上下文、还泄露住处），只给汇总 +
//!    每公里分段；要轨迹用 `--samples N` 显式稀疏采样。
//! 3. **纯函数**。计算分段不碰网络、不碰设备、不碰时钟，可独立测试。

use super::model::{Activity, TrackPoint};
use serde::Serialize;

/// 采样选项。`sample_every` 为 0 表示不导轨迹点。
#[derive(Clone, Copy, Debug, Default)]
pub struct BriefOptions {
    /// 每隔几个轨迹点取一个（0=不导轨迹）。1=全导，慎用。
    pub sample_every: usize,
    /// 最多输出几个分段（每公里一段）。默认 20 封顶，防超长活动爆 token。
    pub max_splits: usize,
}

impl BriefOptions {
    pub fn ai_default() -> Self {
        Self {
            sample_every: 0,
            max_splits: 20,
        }
    }
}

/// 每公里分段：真实由轨迹点算，不靠文件自带汇总。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Split {
    /// 第几公里（1 起）
    pub km: usize,
    /// 这一公里的用时（秒）。文件没记这一公里首尾时间时为 null。
    pub secs: Option<u32>,
    /// 这一公里的平均心率。没有心率数据时为 null。
    pub avg_hr: Option<u8>,
}

/// 采样的一个轨迹点：只留对 AI 有用的几项，经纬度也只在显式采样时出现。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    /// 距起点的累计距离（米，取整）
    pub at_m: u32,
    /// 心率
    pub hr: Option<u8>,
    /// 海拔（米，取整）
    pub alt_m: Option<i32>,
    /// 纬度（显式采样才有）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
}

/// 喂给 AI 的活动摘要。所有 `Option` 字段在 JSON 里是 null（不编造）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Brief {
    pub sport: String,
    /// 开始时间（UTC，ISO 8601）
    pub start: String,
    /// 距离（公里，两位小数）；文件没写就是 null
    pub distance_km: Option<f64>,
    /// 总时长（秒）
    pub duration_secs: Option<u32>,
    /// 平均配速（秒/公里），由真实的距离和时长算，算不出就是 null
    pub pace_secs_per_km: Option<u32>,
    pub avg_hr: Option<u8>,
    pub max_hr: Option<u8>,
    /// 每公里分段
    pub splits: Vec<Split>,
    /// 显式采样时才有的轨迹点
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<Sample>,
    /// 数据来源文件名，方便 AI 引用原始记录
    pub source: String,
}

/// 由距离和时长算配速（秒/公里）。距离或时长无效时返回 None——不猜。
pub fn pace_of(distance_m: Option<f64>, duration_secs: Option<u32>) -> Option<u32> {
    let d = distance_m?;
    let t = duration_secs?;
    if !d.is_finite() || d < 1.0 || t == 0 {
        return None;
    }
    let v = (f64::from(t) / (d / 1000.0)).round();
    if v > f64::from(u32::MAX) {
        return None;
    }
    Some(v as u32)
}

/// 格式化配速给人看：5'30" / km。AI 摘要里也带上，读起来快。
pub fn pace_label(secs_per_km: Option<u32>) -> Option<String> {
    let s = secs_per_km?;
    Some(format!("{}'{:02}\"", s / 60, s % 60))
}

/// 按累计距离切每公里分段。TrackPoint.distance 是累计米数。
///
/// 只认「距离递增」的点；乱序或倒退的点跳过（有些 App 导出的点时间对不齐）。
/// 每段的秒数取该公里首尾两点的时间差，缺时间就是 None。
pub fn splits(points: &[TrackPoint], max_splits: usize) -> Vec<Split> {
    if max_splits == 0 {
        return Vec::new();
    }
    // 先按累计距离分到各公里。公里线上的点（1000m）算下一公里的起点，
    // 这样「第 N 公里用时」= 从 N-1 公里线跑到 N 公里线，语义才对。
    let mut groups: Vec<(usize, Vec<&TrackPoint>)> = Vec::new();
    let mut max_dist = 0.0f64;
    for p in points {
        let d = match p.distance {
            Some(v) if v.is_finite() && v >= 0.0 => v,
            _ => continue,
        };
        if d < max_dist {
            continue; // 距离倒退的点跳过，不把分段算乱
        }
        max_dist = d;
        let km = (d / 1000.0).floor() as usize + 1;
        match groups.last_mut() {
            Some((k, pts)) if *k == km => pts.push(p),
            Some(_) | None => groups.push((km, vec![p])),
        }
    }
    // 尾段只有 1 个点（跑过公里线但没再跑）不算完整一公里，
    // 并进前一段当终点——否则会出现「第 3 公里 0 秒」这种假分段。
    if groups.len() >= 2
        && groups.last().is_some_and(|(_, p)| p.len() == 1)
        && let (Some(tail), Some((_, prev))) = (groups.pop(), groups.last_mut())
    {
        prev.extend(tail.1);
    }
    groups
        .into_iter()
        .take(max_splits)
        .filter_map(|(km, pts)| {
            let first = *pts.first()?;
            let last = *pts.last()?;
            let secs = match (first.time, last.time) {
                (Some(a), Some(b)) => {
                    let delta = (b - a).num_seconds();
                    if delta > 0 && delta <= i64::from(u32::MAX) {
                        Some(delta as u32)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let hrs: Vec<u8> = pts.iter().filter_map(|p| p.heart_rate).collect();
            let avg_hr = if hrs.is_empty() {
                None
            } else {
                Some((hrs.iter().map(|h| u32::from(*h)).sum::<u32>() / hrs.len() as u32) as u8)
            };
            Some(Split { km, secs, avg_hr })
        })
        .collect()
}

/// 稀疏采样轨迹点。编号从第一个点开始数，每 `every` 个取一个。
fn samples(points: &[TrackPoint], every: usize) -> Vec<Sample> {
    if every == 0 {
        return Vec::new();
    }
    points
        .iter()
        .enumerate()
        .filter(|(i, _)| *i % every == 0)
        .map(|(_, p)| Sample {
            at_m: match p.distance {
                Some(d) if d.is_finite() && d >= 0.0 && d <= f64::from(u32::MAX) => d as u32,
                _ => 0,
            },
            hr: p.heart_rate,
            alt_m: p.altitude.map(|a| a.round() as i32),
            lat: p.lat,
            lon: p.lon,
        })
        .collect()
}

/// 生成 AI 摘要。所有换算只用真实字段，缺的留 null。
pub fn brief(activity: &Activity, opts: BriefOptions) -> Brief {
    // 先信文件自带汇总，没有再从轨迹点算（复用 Activity 上现成的方法，
    // 它们处理了乱序时间、跨段、累计距离等坑）。算出的 0 视作「没有」，
    // 宁可写 null 也不给 AI 一个假的「0 公里 / 0 秒」。
    let dist_m = match activity.distance_m() {
        d if d > 0.0 && d.is_finite() => Some(d),
        _ => None,
    };
    let duration = match activity.duration_secs() {
        t if t > 0 => Some(t),
        _ => None,
    };
    let distance_km = dist_m.map(|d| (d / 1000.0 * 100.0).round() / 100.0);
    let pace = pace_of(dist_m, duration);
    Brief {
        sport: activity.sport.label().to_string(),
        start: activity.start.to_rfc3339(),
        distance_km,
        duration_secs: duration,
        pace_secs_per_km: pace,
        avg_hr: activity.summary.avg_heart_rate,
        max_hr: activity.summary.max_heart_rate,
        splits: splits(&activity.points, opts.max_splits),
        samples: samples(&activity.points, opts.sample_every),
        source: activity
            .source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("未知文件")
            .to_string(),
    }
}

/// 序列化成紧凑 JSON（单行，省 token）。
pub fn to_json(b: &Brief) -> Result<String, serde_json::Error> {
    serde_json::to_string(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::model::{SourceKind, Summary};
    use chrono::{TimeZone, Utc};
    use std::path::PathBuf;

    fn activity_with(points: Vec<TrackPoint>, summary: Summary) -> Activity {
        Activity {
            start: Utc.with_ymd_and_hms(2026, 12, 13, 6, 0, 0).unwrap(),
            sport: crate::activity::model::Sport::Running,
            points,
            summary,
            source: PathBuf::from("/tmp/测试.gpx"),
            kind: SourceKind::Gpx,
        }
    }

    fn point(sec: i64, dist_m: f64, hr: Option<u8>) -> TrackPoint {
        TrackPoint {
            time: Some(Utc.timestamp_opt(1_767_000_000 + sec, 0).unwrap()),
            lat: Some(30.0),
            lon: Some(120.0),
            altitude: Some(10.0),
            distance: Some(dist_m),
            heart_rate: hr,
            cadence: None,
            speed: None,
        }
    }

    #[test]
    fn 配速算对且缺一项就不猜() {
        assert_eq!(pace_of(Some(10_000.0), Some(3000)), Some(300));
        assert_eq!(pace_of(Some(10_000.0), None), None);
        assert_eq!(pace_of(None, Some(3000)), None);
        assert_eq!(pace_of(Some(0.0), Some(3000)), None);
        assert_eq!(pace_label(Some(330)), Some("5'30\"".to_string()));
        assert_eq!(pace_label(None), None);
    }

    #[test]
    fn 每公里分段用真实时间差和心率() {
        // 公里线上的点归下一段：第 1 公里 = 0→500m（0→300 秒）
        // 第 2 公里 = 1000→2000m（600→1250 秒），这才是真实的一公里用时
        let pts = vec![
            point(0, 0.0, Some(140)),
            point(300, 500.0, Some(150)),
            point(600, 1000.0, Some(160)),
            point(900, 1500.0, Some(170)),
            point(1250, 2000.0, Some(170)),
        ];
        let got = splits(&pts, 20);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].km, 1);
        assert_eq!(got[0].secs, Some(300));
        assert_eq!(got[0].avg_hr, Some(145));
        assert_eq!(got[1].km, 2);
        assert_eq!(got[1].secs, Some(650));
        assert_eq!(got[1].avg_hr, Some(166));
    }

    #[test]
    fn 没有时间或心率就不编() {
        let mut p = point(0, 0.0, None);
        p.time = None;
        let got = splits(&[p, point(10, 1000.0, None)], 20);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].secs, None, "没时间就不猜秒数");
        assert_eq!(got[0].avg_hr, None, "没心率就不猜心率");
    }

    #[test]
    fn 距离倒退的点被跳过() {
        let pts = vec![
            point(0, 0.0, None),
            point(100, 500.0, None),
            point(200, 200.0, None), // 倒退
            point(600, 1000.0, None),
        ];
        let got = splits(&pts, 20);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].km, 1);
    }

    #[test]
    fn 分段数封顶不爆token() {
        // 每公里两个点，30 公里 → 尾段合并后正好 30 段，封顶 20
        let pts: Vec<_> = (0..30)
            .flat_map(|i| {
                vec![
                    point(i * 600, i as f64 * 1000.0, None),
                    point(i * 600 + 300, i as f64 * 1000.0 + 500.0, None),
                ]
            })
            .collect();
        assert_eq!(splits(&pts, 20).len(), 20);
        assert_eq!(splits(&pts, 0).len(), 0);
    }

    #[test]
    fn 摘要缺字段写null不编造() {
        let a = activity_with(vec![], Summary::default());
        let b = brief(&a, BriefOptions::ai_default());
        assert_eq!(b.distance_km, None);
        assert_eq!(b.duration_secs, None);
        assert_eq!(b.pace_secs_per_km, None);
        assert!(b.samples.is_empty());
        let json = to_json(&b).unwrap();
        assert!(json.contains("\"distance_km\":null"), "{json}");
        assert!(!json.contains("lat"), "默认不该泄露 GPS：{json}");
    }

    #[test]
    fn 显式采样才带经纬度() {
        let pts = vec![
            point(0, 0.0, Some(140)),
            point(10, 100.0, Some(150)),
            point(20, 200.0, Some(160)),
        ];
        let a = activity_with(
            pts,
            Summary {
                distance_m: Some(1000.0),
                duration_secs: Some(300),
                ..Default::default()
            },
        );
        let b = brief(
            &a,
            BriefOptions {
                sample_every: 2,
                max_splits: 20,
            },
        );
        assert_eq!(b.samples.len(), 2);
        assert_eq!(b.samples[0].at_m, 0);
        assert_eq!(b.samples[1].at_m, 200);
        assert_eq!(b.samples[0].hr, Some(140));
        let json = to_json(&b).unwrap();
        assert!(json.contains("\"lat\""), "显式采样要有经纬度：{json}");
        assert_eq!(b.pace_secs_per_km, Some(300));
    }

    #[test]
    fn 紧凑json是单行() {
        let a = activity_with(vec![point(0, 0.0, None)], Summary::default());
        let json = to_json(&brief(&a, BriefOptions::ai_default())).unwrap();
        assert!(!json.contains('\n'), "单行省 token");
    }

    #[test]
    fn ai_默认不导轨迹且分段封顶二十() {
        let o = BriefOptions::ai_default();
        assert_eq!(o.sample_every, 0);
        // derive 的 Default 会把 max_splits 也置 0；ai_default 必须显式给 20，
        // 否则变异成 Default::default() 时这里会是 0
        assert_eq!(o.max_splits, 20);
    }

    #[test]
    fn 配速距离门槛不到一米拒绝正好一米可用() {
        // 0.5 米：距离无效返回 None，不能算出一个离谱配速
        assert_eq!(pace_of(Some(0.5), Some(60)), None);
        // 正好 1 米：门槛是严格 < 1.0 才拒，边界钉成 Some
        assert_eq!(pace_of(Some(1.0), Some(1)), Some(1000));
    }

    #[test]
    fn 配速溢出守卫严格大于上限正好边界仍接受() {
        // 1 米 / u32::MAX 秒 → 配速约 4.29e12 秒/公里，超过 u32 装得下的秒/公里，
        // 守卫返回 None，而不是 as u32 截断/饱和出一个假值。
        assert_eq!(pace_of(Some(1.0), Some(u32::MAX)), None);
        // 1000 米 / u32::MAX 秒 → 配速正好 u32::MAX。守卫是严格 >：等于上限不拦，
        // 给 Some(MAX)。把 > 改成 >= 或 == 都会在这个边界错判成 None。
        assert_eq!(pace_of(Some(1000.0), Some(u32::MAX)), Some(u32::MAX));
    }

    #[test]
    fn 非有限距离的点被跳过且不污染后续分段() {
        // +inf：is_finite 为 false 但 >= 0 为 true，专门钉住 && 不能改成 ||
        let pts = vec![
            point(0, 0.0, None),
            point(10, f64::INFINITY, None),
            point(20, 1000.0, None),
        ];
        let got = splits(&pts, 20);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].km, 1);
        assert_eq!(got[0].secs, Some(20));
    }

    #[test]
    fn 同公里首尾时间相同给null而不是零秒假分段() {
        // 两个点在同一公里、同一时刻（重复时间戳）：delta=0 不能写成 Some(0)
        let pts = vec![point(100, 100.0, None), point(100, 900.0, None)];
        let got = splits(&pts, 20);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].km, 1);
        assert_eq!(got[0].secs, None, "delta=0 不是有效用时，不能给 0 秒");
    }

    #[test]
    fn 采样越界距离回退零而不是饱和成u32最大值() {
        // 5e9 米 > u32::MAX（约 4.29e9）：有限且为正但塞不进 at_m，回退 0
        let pts = vec![point(0, 5_000_000_000.0, Some(140))];
        let out = samples(&pts, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].at_m, 0);
    }

    #[test]
    fn 距离换算成公里两位小数() {
        let a = activity_with(
            vec![],
            Summary {
                distance_m: Some(1000.0),
                ..Default::default()
            },
        );
        let b = brief(&a, BriefOptions::ai_default());
        assert_eq!(b.distance_km, Some(1.0));
    }
}
