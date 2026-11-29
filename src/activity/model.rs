//! 一次运动的统一表示。
//!
//! 咕咚给的是 GPX、数字心动/佳明给的是 TCX 或 FIT，字段名各写各的。
//! 这里把它们压成同一份结构，后面的去重、转格式、写手表都只认这一份。

use chrono::{DateTime, Duration, Local, Utc};
use std::fmt;
use std::path::PathBuf;

/// 运动类型。只保留跑步的人真正会用的几种，其余归到 Other 并保留原文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sport {
    Running,
    TrailRunning,
    TreadmillRunning,
    Walking,
    Hiking,
    Cycling,
    Other,
}

impl Sport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "跑步",
            Self::TrailRunning => "越野跑",
            Self::TreadmillRunning => "跑步机",
            Self::Walking => "健走",
            Self::Hiking => "徒步",
            Self::Cycling => "骑行",
            Self::Other => "其他",
        }
    }

    /// TCX 里 Activity 的 Sport 属性只认 Running / Biking / Other。
    pub fn to_tcx(self) -> &'static str {
        match self {
            Self::Running | Self::TrailRunning | Self::TreadmillRunning => "Running",
            Self::Cycling => "Biking",
            _ => "Other",
        }
    }

    /// FIT 的 sport 枚举值。
    pub fn fit_sport(self) -> u8 {
        match self {
            Self::Running | Self::TrailRunning | Self::TreadmillRunning => 1,
            Self::Cycling => 2,
            Self::Walking => 11,
            Self::Hiking => 17,
            Self::Other => 0,
        }
    }

    /// FIT 的 sub_sport 枚举值（跑步机 / 越野要单独标，不然手表分类不对）。
    pub fn fit_sub_sport(self) -> u8 {
        match self {
            Self::TreadmillRunning => 2,
            Self::TrailRunning => 4,
            _ => 0,
        }
    }

    /// 从各种来源的字符串猜运动类型。fit 的枚举值另走 from_fit。
    pub fn parse(s: &str) -> Self {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "running" | "run" | "户外跑" | "跑步" => Self::Running,
            "trail_running" | "trailrunning" | "trail" | "越野跑" => Self::TrailRunning,
            "treadmill" | "indoor_running" | "室内跑" | "跑步机" => Self::TreadmillRunning,
            "walking" | "walk" | "健走" | "步行" => Self::Walking,
            "hiking" | "hike" | "徒步" | "登山" => Self::Hiking,
            "cycling" | "biking" | "bike" | "骑行" => Self::Cycling,
            _ => Self::Other,
        }
    }

    pub fn from_fit(v: u8) -> Self {
        match v {
            1 => Self::Running,
            2 => Self::Cycling,
            11 => Self::Walking,
            17 => Self::Hiking,
            _ => Self::Other,
        }
    }
}

/// 一个轨迹点。缺的字段一律 None，不编数据。
#[derive(Clone, Debug, Default)]
pub struct TrackPoint {
    pub time: Option<DateTime<Utc>>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub altitude: Option<f64>,
    pub distance: Option<f64>,
    pub heart_rate: Option<u8>,
    pub cadence: Option<u8>,
    pub speed: Option<f64>,
}

impl TrackPoint {
    pub fn has_position(&self) -> bool {
        self.lat.is_some() && self.lon.is_some()
    }
}

/// 文件里自带的汇总值。轨迹点不全时靠它兜底（室内跑常常只有汇总没有点）。
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub duration_secs: Option<u32>,
    pub distance_m: Option<f64>,
    pub calories: Option<u32>,
    pub avg_heart_rate: Option<u8>,
    pub max_heart_rate: Option<u8>,
}

/// 来源格式，决定后面怎么处理：已经解析过的最好别重复转。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Gpx,
    Tcx,
    Fit,
}

impl SourceKind {
    pub fn from_ext(ext: &str) -> Option<Self> {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "gpx" => Some(Self::Gpx),
            "tcx" => Some(Self::Tcx),
            "fit" => Some(Self::Fit),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Activity {
    pub start: DateTime<Utc>,
    pub sport: Sport,
    pub points: Vec<TrackPoint>,
    pub summary: Summary,
    pub source: PathBuf,
    pub kind: SourceKind,
}

impl fmt::Debug for Activity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Activity")
            .field("start", &self.start)
            .field("sport", &self.sport)
            .field("points", &self.points.len())
            .field("source", &self.source)
            .field("kind", &self.kind)
            .finish()
    }
}

/// 去重用的粗指纹：开始时间取整到分钟、时长取整到 10 秒、距离取整到 10 米。
/// 同一次活动从 GPX 和 TCX 各导一遍，这三个数是几乎一样的，就靠它认出来。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ActivityKey {
    pub start_min: i64,
    pub duration_10s: u32,
    pub distance_10m: u32,
}

impl Activity {
    pub fn new(start: DateTime<Utc>, sport: Sport, kind: SourceKind, source: PathBuf) -> Self {
        Self {
            start,
            sport,
            points: Vec::new(),
            summary: Summary::default(),
            source,
            kind,
        }
    }

    pub fn duration_secs(&self) -> u32 {
        if let Some(d) = self.summary.duration_secs {
            if d > 0 {
                return d;
            }
        }
        let times: Vec<DateTime<Utc>> = self.points.iter().filter_map(|p| p.time).collect();
        match (times.first(), times.last()) {
            (Some(a), Some(b)) if b > a => (*b - *a).num_seconds().max(0) as u32,
            _ => 0,
        }
    }

    /// 距离优先用文件里写的；没有就把轨迹点按大圆距离加起来。
    pub fn distance_m(&self) -> f64 {
        if let Some(d) = self.summary.distance_m {
            if d > 0.0 {
                return d;
            }
        }
        // 轨迹点自带累计距离时，最后一个点就是总距离（比逐点累加准）
        if let Some(d) = self.points.iter().rev().find_map(|p| p.distance) {
            if d > 0.0 {
                return d;
            }
        }
        let mut total = 0.0;
        let mut prev: Option<(f64, f64)> = None;
        for p in &self.points {
            if let (Some(lat), Some(lon)) = (p.lat, p.lon) {
                if let Some((plat, plon)) = prev {
                    total += haversine_m(plat, plon, lat, lon);
                }
                prev = Some((lat, lon));
            }
        }
        total
    }

    pub fn avg_heart_rate(&self) -> Option<u8> {
        if let Some(hr) = self.summary.avg_heart_rate {
            return Some(hr);
        }
        let hrs: Vec<u32> = self
            .points
            .iter()
            .filter_map(|p| p.heart_rate.map(u32::from))
            .collect();
        if hrs.is_empty() {
            return None;
        }
        Some((hrs.iter().sum::<u32>() / hrs.len() as u32) as u8)
    }

    pub fn max_heart_rate(&self) -> Option<u8> {
        if let Some(hr) = self.summary.max_heart_rate {
            return Some(hr);
        }
        self.points.iter().filter_map(|p| p.heart_rate).max()
    }

    pub fn avg_cadence(&self) -> Option<u8> {
        let v: Vec<u32> = self
            .points
            .iter()
            .filter_map(|p| p.cadence.map(u32::from))
            .collect();
        if v.is_empty() {
            None
        } else {
            Some((v.iter().sum::<u32>() / v.len() as u32) as u8)
        }
    }

    /// 卡路里没给就按体重 65kg 估一个：跑步约 1 kcal/kg/km，骑行约 0.35。
    /// 只影响 Connect 上的一个展示字段，不影响轨迹，报告里会注明是估算。
    pub fn calories_or_estimate(&self) -> (u32, bool) {
        if let Some(c) = self.summary.calories {
            if c > 0 {
                return (c, false);
            }
        }
        let km = self.distance_m() / 1000.0;
        let factor = if self.sport == Sport::Cycling {
            0.35
        } else {
            1.0
        };
        ((km * 65.0 * factor).round() as u32, true)
    }

    pub fn key(&self) -> ActivityKey {
        ActivityKey {
            start_min: self.start.timestamp().div_euclid(60),
            duration_10s: self.duration_secs() / 10,
            distance_10m: (self.distance_m() / 10.0).round() as u32,
        }
    }

    /// 判断两条记录是不是同一次运动。
    /// 先比粗指纹；再放宽到「同一天 + 时长差 ≤60 秒 + 距离差 ≤2%」，
    /// 因为不同平台算距离的口径略有差异，指纹会差一格。
    pub fn is_same_run(&self, other: &Self) -> bool {
        same_run(
            self.start.timestamp(),
            self.duration_secs(),
            self.distance_m(),
            other.start.timestamp(),
            other.duration_secs(),
            other.distance_m(),
        )
    }

    /// 数据完整度打分：同一批里有多份时，留下分数最高的那份。
    /// 心率最值钱（GPX 通常没有），其次是轨迹点密度和海拔。
    pub fn quality(&self) -> u32 {
        let mut score = 0;
        if self.points.iter().any(|p| p.heart_rate.is_some())
            || self.summary.avg_heart_rate.is_some()
        {
            score += 100;
        }
        score += self
            .points
            .iter()
            .filter(|p| p.has_position())
            .count()
            .min(2000) as u32
            / 10;
        if self.points.iter().any(|p| p.altitude.is_some()) {
            score += 20;
        }
        if self.points.iter().any(|p| p.cadence.is_some()) {
            score += 20;
        }
        if self.summary.distance_m.unwrap_or(0.0) > 0.0 {
            score += 10;
        }
        score
    }

    /// 输出用的文件名：日期 + 时间 + 类型 + 距离，全用本地时间，方便人看。
    pub fn file_stem(&self) -> String {
        let local = self.start.with_timezone(&Local);
        format!(
            "{}-{}-{}km",
            local.format("%Y-%m-%d-%H%M"),
            self.sport.label(),
            km_number(self.distance_m() / 1000.0)
        )
    }

    /// 一句话摘要，报告里用。
    pub fn brief(&self) -> String {
        let local = self.start.with_timezone(&Local);
        let dur = self.duration_secs();
        format!(
            "{} {} · {} · {}",
            local.format("%Y-%m-%d %H:%M"),
            self.sport.label(),
            format_duration(dur),
            format_km(self.distance_m())
        )
    }
}

/// 判断两条记录是不是同一次运动。账本里只有三个数（没存整条轨迹），
/// 所以这个判断必须能只靠「开始时间 + 时长 + 距离」完成。
pub fn same_run(
    a_start: i64,
    a_dur: u32,
    a_dist: f64,
    b_start: i64,
    b_dur: u32,
    b_dist: f64,
) -> bool {
    let dt = (a_start - b_start).abs();
    if dt <= 60
        && a_dur / 10 == b_dur / 10
        && (a_dist / 10.0).round() as i64 == (b_dist / 10.0).round() as i64
    {
        return true;
    }
    if dt > 180 {
        return false;
    }
    let dur_gap = (i64::from(a_dur) - i64::from(b_dur)).abs();
    let dist_gap = (a_dist - b_dist).abs();
    let dist_tol = (a_dist.max(b_dist) * 0.02).max(100.0);
    dur_gap <= 60 && dist_gap <= dist_tol
}

/// 往手表写活动文件的结果。
#[derive(Clone, Debug, Default)]
pub struct ActivityPushReport {
    pub ok: usize,
    pub fail: usize,
    pub failed: Vec<(String, String)>,
    /// 实际写进去的目录（不同固件可能是 GARMIN/Activity 或 Activity）
    pub folder: String,
    pub notes: Vec<String>,
}

pub fn format_duration(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_km(m: f64) -> String {
    format!("{} km", km_number(m / 1000.0))
}

/// 公里数的数字部分：最多四位小数、至少两位。
///
/// 马拉松是 42195 米，正好 42.195 km；半马是 21097.5 米，正好 21.0975 km。
/// 固定两位小数会把它们舍成 42.20 和 21.10，看着像多跑了几十米——
/// 用户第一反应就是「马拉松不是 42.195 吗」。
/// 所以精度要留到第四位，多出来的那个 0 由末尾清零去掉：
/// 42.1950 → 42.195，21.0975 → 21.0975，5.0000 → 5.00。
pub fn km_number(km: f64) -> String {
    let s = format!("{km:.4}");
    let Some(dot) = s.find('.') else {
        return s;
    };
    let (int_part, frac) = s.split_at(dot);
    // 用 `0<2`（左对齐、补零到两位）而不是 `while len < 2 { push }`：
    // 后者被变异成 `>` 会变成死循环，测试只能靠超时才抓住，看着像卡死。
    let frac = frac.trim_start_matches('.').trim_end_matches('0');
    format!("{int_part}.{frac:0<2}")
}

pub fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().asin()
}

/// 把一串没有时区的时间戳按「最接近现在」的方式落到 UTC。
/// 有些导出工具写的是本地时间却不带时区，直接当 UTC 会让活动跑到 8 小时前。
pub fn guess_utc(t: chrono::NaiveDateTime) -> DateTime<Utc> {
    let as_utc = DateTime::<Utc>::from_naive_utc_and_offset(t, Utc);
    let now = Utc::now();
    let drift = (as_utc - now).num_hours();
    if drift > 6 {
        // 比现在晚 6 小时以上，说明被当成本地时间写了，扣掉本地时差
        let offset = Local::now().offset().local_minus_utc() as i64;
        as_utc - Duration::seconds(offset)
    } else {
        as_utc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn mk(start: &str, dur: u32, dist: f64) -> Activity {
        let mut a = Activity::new(
            at(start),
            Sport::Running,
            SourceKind::Tcx,
            PathBuf::from("x"),
        );
        a.summary.duration_secs = Some(dur);
        a.summary.distance_m = Some(dist);
        a
    }

    #[test]
    fn same_run_from_two_formats_is_detected() {
        let a = mk("2026-11-01T01:00:00Z", 1800, 5000.0);
        // 距离口径差 40 米、时长差 5 秒，仍是同一次
        let b = mk("2026-11-01T01:00:03Z", 1805, 5040.0);
        assert!(a.is_same_run(&b));
    }

    #[test]
    fn different_runs_are_not_merged() {
        let a = mk("2026-11-01T01:00:00Z", 1800, 5000.0);
        let b = mk("2026-11-02T01:00:00Z", 1800, 5000.0);
        assert!(!a.is_same_run(&b));
        let c = mk("2026-11-01T01:00:00Z", 2400, 7000.0);
        assert!(!a.is_same_run(&c));
    }

    #[test]
    fn distance_falls_back_to_haversine() {
        let mut a = Activity::new(
            at("2026-11-01T01:00:00Z"),
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::new(),
        );
        a.points.push(TrackPoint {
            lat: Some(39.9000),
            lon: Some(116.4000),
            ..Default::default()
        });
        a.points.push(TrackPoint {
            lat: Some(39.9090),
            lon: Some(116.4000),
            ..Default::default()
        });
        let d = a.distance_m();
        assert!((d - 1000.0).abs() < 30.0, "约 1 公里，实际 {d}");
    }

    #[test]
    fn duration_uses_summary_then_points() {
        let mut a = Activity::new(
            at("2026-11-01T01:00:00Z"),
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::new(),
        );
        a.points.push(TrackPoint {
            time: Some(at("2026-11-01T01:00:00Z")),
            ..Default::default()
        });
        a.points.push(TrackPoint {
            time: Some(at("2026-11-01T01:30:00Z")),
            ..Default::default()
        });
        assert_eq!(a.duration_secs(), 1800);
        a.summary.duration_secs = Some(1790);
        assert_eq!(a.duration_secs(), 1790);
    }

    #[test]
    fn tcx_sport_mapping_is_legal() {
        assert_eq!(Sport::TrailRunning.to_tcx(), "Running");
        assert_eq!(Sport::Cycling.to_tcx(), "Biking");
        assert_eq!(Sport::Hiking.to_tcx(), "Other");
    }

    #[test]
    fn quality_prefers_file_with_heart_rate() {
        let mut with_hr = mk("2026-11-01T01:00:00Z", 1800, 5000.0);
        with_hr.points.push(TrackPoint {
            heart_rate: Some(150),
            ..Default::default()
        });
        let without = mk("2026-11-01T01:00:00Z", 1800, 5000.0);
        assert!(with_hr.quality() > without.quality());
    }

    /// 马拉松是 42195 米，正好 42.195 km。原来固定两位小数会舍成 42.20，
    /// 用户第一反应就是「马拉松不是 42.195 吗」——数据显示得比实际多，是硬伤。
    /// 半马同理：21097.5 米是 21.0975 km，不能显示成 21.098 或 21.10。
    #[test]
    fn 马拉松和半马都要写成实际距离() {
        assert_eq!(km_number(42.195), "42.195");
        assert_eq!(format_km(42195.0), "42.195 km");
        assert_eq!(km_number(21.0975), "21.0975");
        assert_eq!(format_km(21097.5), "21.0975 km");
    }

    /// 三位只在真需要时出现，日常距离还是两位，表格不会变花。
    #[test]
    fn 日常距离仍是两位小数() {
        assert_eq!(km_number(5.0), "5.00");
        assert_eq!(km_number(2.22), "2.22");
        assert_eq!(km_number(1.1), "1.10");
        assert_eq!(format_km(1110.0), "1.11 km");
    }
}
