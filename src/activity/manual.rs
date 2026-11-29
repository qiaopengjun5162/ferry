//! 没有会员、导不出文件时的兜底：把跑步记录整理成一张「手动录入清单」。
//!
//! 佳明的「手动添加活动」只收四样东西：日期、类型、距离、时长。
//! 所以不需要轨迹，只要把这四样从咕咚的列表里抄出来，按顺序填进去就行。
//!
//! 这一层不碰网络、不碰设备，输入是纯文本（粘贴的、CSV、Excel 导出的都行），
//! 输出是一张按时间排好、带配速和勾选框的表 —— 手填的时候不用再算、不用再找。

use crate::activity::model::{Sport, km_number};
use chrono::{Datelike, NaiveDate, NaiveTime};

/// 网页版「手动活动」的入口路径，全项目只写这一处。
///
/// 两个踩过的坑：
/// 1. **手机 App 里没有这个入口**（2026-11-29 用户实测翻遍「更多 → 活动」也没有），
///    所以不要再让人去 App 里找，那是把人引到死路上。
/// 2. 只写「右上角 +」也不够——那个 + 只在「所有活动」页里才有，
///    站在首页右上角什么都没有。官方文档也是把「活动 → 所有活动」写全的。
pub const WEB_FILL_STEPS: &str = "电脑浏览器开 connect.garmin.cn（国际版是 connect.garmin.com）→ 左边「活动」→「所有活动」→ 右上角「+ 手动活动」";

/// 一条待手动录入的活动。
pub struct ManualRun {
    pub date: NaiveDate,
    pub time: Option<NaiveTime>,
    pub sport: Sport,
    /// 距离，米
    pub distance_m: f64,
    /// 时长，秒
    pub duration_secs: u32,
    /// 原始那一行，填错了能对着找回
    pub raw: String,
}

impl ManualRun {
    pub fn new(
        date: NaiveDate,
        time: Option<NaiveTime>,
        sport: Sport,
        distance_m: f64,
        duration_secs: u32,
        raw: String,
    ) -> Self {
        Self {
            date,
            time,
            sport,
            distance_m,
            duration_secs,
            raw,
        }
    }

    pub fn pace_secs_per_km(&self) -> Option<u32> {
        if self.distance_m < 1.0 {
            return None;
        }
        Some((f64::from(self.duration_secs) / (self.distance_m / 1000.0)).round() as u32)
    }

    pub fn km(&self) -> f64 {
        self.distance_m / 1000.0
    }
}

/// 解析结果：认出来的、没认出来的。
pub struct Parsed {
    pub runs: Vec<ManualRun>,
    pub bad: Vec<(String, String)>, // (原文, 为什么没认出来)
}

/// 文本可能是 UTF-8，也可能是 Excel 另存的 GBK（中文 Windows 上很常见）。
pub fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GBK.decode(bytes);
            cow.into_owned()
        }
    }
}

pub fn parse(text: &str) -> Parsed {
    let mut runs = Vec::new();
    let mut bad = Vec::new();

    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || is_header(line) || is_rule(line) {
            continue;
        }
        match parse_line(line) {
            Ok(run) => runs.push(run),
            Err(why) => bad.push((line.to_string(), why)),
        }
    }

    // 表按时间从老到新排：Connect 手动录入时顺着填不容易漏
    runs.sort_by_key(|r| (r.date, r.time));
    Parsed { runs, bad }
}

fn is_rule(line: &str) -> bool {
    line.chars()
        .all(|c| matches!(c, '-' | '=' | '_' | '+' | '|' | ' '))
}

/// 表头行：同时出现「距离」「时长」这类词，说明下面都是数据。
fn is_header(line: &str) -> bool {
    let l = line.to_lowercase();
    let has_dist = l.contains("距离") || l.contains("里程") || l.contains("distance");
    let has_time = l.contains("时长") || l.contains("用时") || l.contains("duration");
    has_dist && has_time
}

fn parse_line(line: &str) -> Result<ManualRun, String> {
    let chunks = split_chunks(line);

    let mut date: Option<NaiveDate> = None;
    let mut time: Option<NaiveTime> = None;
    let mut dur_strong: Option<u32> = None; // 带 3 段冒号或「小时/分」的，可信
    let mut dur_weak: Option<u32> = None; // 只有 mm:ss 两段的，可能是配速
    let mut dist_strong: Option<f64> = None; // 带 km / 公里 / m 单位的
    let mut dist_weak: Option<f64> = None; // 光秃秃一个数字
    let mut sport: Option<Sport> = None;

    for chunk in &chunks {
        let c = chunk.trim().trim_matches('"').trim();
        if c.is_empty() || is_pace(c) {
            continue;
        }
        if date.is_none() {
            if let Some((d, t)) = parse_date(c) {
                date = Some(d);
                time = t;
                continue;
            }
        }
        if let Some((secs, strong)) = parse_duration(c) {
            if strong && dur_strong.is_none() {
                dur_strong = Some(secs);
            } else if !strong && dur_weak.is_none() {
                dur_weak = Some(secs);
            }
            continue;
        }
        if let Some((m, strong)) = parse_distance(c) {
            if strong && dist_strong.is_none() {
                dist_strong = Some(m);
            } else if !strong && dist_weak.is_none() {
                dist_weak = Some(m);
            }
            continue;
        }
        if sport.is_none() {
            sport = sport_of(c);
        }
    }

    let date = date.ok_or_else(|| "找不到日期".to_string())?;
    let distance_m = dist_strong
        .or(dist_weak)
        .ok_or_else(|| "找不到距离".to_string())?;
    let mut duration_secs = dur_strong
        .or(dur_weak)
        .ok_or_else(|| "找不到时长".to_string())?;

    // 两段冒号的歧义：「1:52」可能是 1 小时 52 分，也可能是 1 分 52 秒。
    // 用配速反推：跑 10 公里只花 1 分 52 秒是不可能的，那就按「时:分」重算。
    if dur_strong.is_none() && dur_weak.is_some() && distance_m > 0.0 {
        let pace = f64::from(duration_secs) / (distance_m / 1000.0);
        if pace < 150.0 {
            // 反推回「时:分」：原值 = 分钟*60 + 秒
            let mm = duration_secs / 60;
            let ss = duration_secs % 60;
            let as_hm = mm * 3600 + ss * 60;
            if f64::from(as_hm) / (distance_m / 1000.0) < 900.0 {
                duration_secs = as_hm;
            }
        }
    }

    Ok(ManualRun {
        date,
        time,
        sport: sport.unwrap_or(Sport::Running),
        distance_m,
        duration_secs,
        raw: line.to_string(),
    })
}

/// 把一行切成小块。逗号/竖线/分号是 csv 的分隔，空格是人手抄时的分隔，
/// 但「21.1 km」这种数字和单位分开的要把它们粘回去，否则数字会变成没单位的。
fn split_chunks(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for piece in line.split([',', '\t', '|', ';', '；', '，']) {
        for word in piece.split_whitespace() {
            if is_unit_word(word) {
                if let Some(last) = out.last_mut() {
                    last.push_str(word);
                    continue;
                }
            }
            // 「2026-11-14 06:30」这种日期和时间被空格拆开的，粘回去
            if let Some(last) = out.last_mut() {
                if looks_like_clock(word) && is_date_only(last) {
                    last.push(' ');
                    last.push_str(word);
                    continue;
                }
            }
            out.push(word.to_string());
        }
    }
    out
}

fn is_unit_word(w: &str) -> bool {
    matches!(
        w,
        "km" | "KM" | "Km" | "公里" | "千米" | "m" | "米" | "h" | "min" | "分钟" | "秒"
    )
}

fn is_date_only(s: &str) -> bool {
    parse_date(s).is_some()
}

fn looks_like_clock(w: &str) -> bool {
    let parts: Vec<&str> = w.split(':').collect();
    parts.len() == 2
        && parts
            .iter()
            .all(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
}

/// 配速（5'30"、5分30秒/km、配速 5:30）不能当距离或时长用。
fn is_pace(c: &str) -> bool {
    c.contains("配速")
        || c.to_lowercase().contains("pace")
        || c.contains('\'')
        || c.contains('′')
        || c.contains('″')
        || c.contains('"')
}

fn parse_date(s: &str) -> Option<(NaiveDate, Option<NaiveTime>)> {
    // 先抠出所有数字，再看分隔符是哪种写法
    let nums = numbers_in(s);
    if nums.len() < 2 {
        return None;
    }
    let today = chrono::Local::now().date_naive();

    let (y, m, d, rest) = if nums[0] >= 1900 && nums.len() >= 3 {
        (nums[0] as i32, nums[1] as u32, nums[2] as u32, &nums[3..])
    } else if nums.len() >= 2 {
        // 只写了月日：按今年算（咕咚的列表里常这样）
        (today.year(), nums[0] as u32, nums[1] as u32, &nums[2..])
    } else {
        return None;
    };

    let date = NaiveDate::from_ymd_opt(y, m, d)?;
    let time = if rest.len() >= 2 && rest[0] < 24 && rest[1] < 60 {
        NaiveTime::from_hms_opt(rest[0] as u32, rest[1] as u32, 0)
    } else {
        None
    };
    Some((date, time))
}

/// 抠数字：把 2026-11-14、3/16、6:30 里的数都按顺序拿出来。
fn numbers_in(s: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse::<i64>() {
                out.push(v);
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(v) = cur.parse::<i64>() {
            out.push(v);
        }
    }
    out
}

/// 解析时长。返回 (秒, 是否可信)。
/// 可信 = 三段冒号（1:52:30）或明确带「小时/分/秒」；两段冒号（28:00）不可信，
/// 因为配速也是这个写法。
fn parse_duration(s: &str) -> Option<(u32, bool)> {
    let t = s.trim();

    // 1:52:30 / 01:52:30
    if t.contains(':') {
        let parts: Vec<&str> = t.split(':').collect();
        if (2..=3).contains(&parts.len())
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            let v: Vec<u32> = parts.iter().filter_map(|p| p.parse().ok()).collect();
            if v.len() != parts.len() {
                return None;
            }
            return match v.len() {
                3 => Some((v[0] * 3600 + v[1] * 60 + v[2], true)),
                _ => Some((v[0] * 60 + v[1], false)),
            };
        }
        return None;
    }

    // 1小时52分30秒 / 1h52m / 52分30秒 / 45分钟 / 90秒
    let has_cn = t.contains('时') || t.contains('分') || t.contains('秒');
    let has_en = t.contains('h') || t.contains("min") || t.contains('s');
    if !has_cn && !has_en {
        return None;
    }
    let nums = numbers_in(t);
    if nums.is_empty() {
        return None;
    }

    let mut secs: u32 = 0;
    let mut matched = false;
    if t.contains('时') || t.contains('h') {
        secs += nums.first().copied().unwrap_or(0) as u32 * 3600;
        matched = true;
    }
    if t.contains('分') || t.contains("min") {
        let m = if matched {
            nums.get(1).copied().unwrap_or(0)
        } else {
            nums.first().copied().unwrap_or(0)
        };
        secs += m as u32 * 60;
        matched = true;
    }
    if t.contains('秒') || t.ends_with('s') {
        let s_val = if matched {
            *nums.last().unwrap_or(&0)
        } else {
            nums[0]
        };
        secs += s_val as u32;
        matched = true;
    }
    if matched && secs > 0 {
        Some((secs, true))
    } else {
        None
    }
}

/// 给成绩单模块用的薄封装：只关心「多少米」。
pub fn parse_distance_m(s: &str) -> Option<f64> {
    parse_distance(s).map(|(m, _)| m)
}

/// 给成绩单模块用的薄封装：只关心「多少秒」。
pub fn parse_duration_secs(s: &str) -> Option<u32> {
    parse_duration(s).map(|(v, _)| v)
}

/// 解析距离，返回 (米, 是否带单位)。
fn parse_distance(s: &str) -> Option<(f64, bool)> {
    let t = s.trim();
    let lower = t.to_lowercase();
    // 单位优先级：公里/km 在前，否则「公里」会被「里」之类骗过去
    let (value, strong) = if let Some(v) = number_before_unit(t, &["公里", "千米"]) {
        (v * 1000.0, true)
    } else if let Some(v) = number_before_unit(&lower, &["km"]) {
        (v * 1000.0, true)
    } else if let Some(v) = number_before_unit(t, &["米"]) {
        (v, true)
    } else if let Some(v) = number_before_unit(&lower, &["m"]) {
        (v, true)
    } else {
        let v = t.parse::<f64>().ok()?;
        // 没有单位：跑量一般写公里（5、21.1、42.2），写米的很少
        if !(1.0..=250.0).contains(&v) {
            return None;
        }
        (v * 1000.0, false)
    };
    if value <= 0.0 {
        return None;
    }
    Some((value, strong))
}

/// "21.1km" → 21.1；"21100 m" → 21100。要求数字紧贴在单位前面（允许一个空格）。
fn number_before_unit(s: &str, units: &[&str]) -> Option<f64> {
    for unit in units {
        if let Some(pos) = s.rfind(unit) {
            let head = s[..pos].trim();
            let head = head.trim_end_matches(['(', '（', ':', '：', ' ']);
            if head.is_empty() {
                continue;
            }
            // 只取紧挨着单位的那个数（"配速 5 距离 10km" 里要 10）
            let token = head
                .split(|c: char| !(c.is_ascii_digit() || c == '.'))
                .rfind(|x| !x.is_empty())?;
            if let Ok(v) = token.parse::<f64>() {
                return Some(v);
            }
        }
    }
    None
}

fn sport_of(c: &str) -> Option<Sport> {
    let l = c.to_lowercase();
    if l.contains("越野") || l.contains("trail") {
        return Some(Sport::TrailRunning);
    }
    if l.contains("跑步机") || l.contains("treadmill") {
        return Some(Sport::TreadmillRunning);
    }
    if l.contains("跑") || l.contains("run") || l.contains("马拉松") || l.contains("半马") {
        return Some(Sport::Running);
    }
    if l.contains("骑") || l.contains("cycle") || l.contains("bike") {
        return Some(Sport::Cycling);
    }
    if l.contains("徒步") || l.contains("登山") || l.contains("hike") {
        return Some(Sport::Hiking);
    }
    if l.contains("走") || l.contains("walk") {
        return Some(Sport::Walking);
    }
    None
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

/// 骑车看均速（km/h）才合理，跑步看配速。硬把骑行换算成配速会得出
/// 「2'28"/km」这种看不懂的数字。
pub fn format_pace_or_speed(sport: Sport, km: f64, secs: u32) -> String {
    if matches!(sport, Sport::Cycling) {
        if secs == 0 {
            return "-".into();
        }
        let speed = km / (f64::from(secs) / 3600.0);
        return format!("{speed:.1} km/h");
    }
    format_pace(if km > 0.0 {
        Some((f64::from(secs) / km).round() as u32)
    } else {
        None
    })
}

pub fn format_pace(secs: Option<u32>) -> String {
    match secs {
        Some(v) => format!("{}'{:02}\"", v / 60, v % 60),
        None => "-".into(),
    }
}

/// 生成一张能打印、能对着填的清单。
pub fn render(runs: &[ManualRun]) -> String {
    render_with_title(runs, "旧跑步记录 · 手动录入清单")
}

pub fn render_with_title(runs: &[ManualRun], title: &str) -> String {
    render_with_title_marks(runs, title, &[])
}

/// 和 `render_with_title` 一样，只是最后一列可以带「已录入」的说明。
///
/// `marks` 和 `runs` 一一对应，空串表示还没录入（打空勾）。成绩单那条线
/// 上传成功之后会把活动编号写回来，跑第二遍就能看出哪几场已经进 Connect 了。
pub fn render_with_title_marks(runs: &[ManualRun], title: &str, marks: &[String]) -> String {
    let mut out = String::new();
    let total_km: f64 = runs.iter().map(|r| r.km()).sum();
    let total_secs: u32 = runs.iter().map(|r| r.duration_secs).sum();

    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!(
        "共 {} 条，合计 {} km，累计 {}。\n\n",
        runs.len(),
        km_number(total_km),
        format_duration(total_secs)
    ));
    out.push_str("怎么填：\n\n");
    out.push_str(&format!(
        "1. {WEB_FILL_STEPS}。手机 App 里没有这个入口，别在 App 里找。\n"
    ));
    out.push_str("2. 按表里的顺序填：类型、日期、开始时间、距离、时长。配速不用填，佳明自己算。\n");
    out.push_str("3. 填完一条在最后一列打个勾，中途走开也不会乱。\n\n");
    out.push_str(
        "> 手动添加的活动只有摘要，没有轨迹和心率；也不会跑到手表上，只在 Connect 里看得到。\n\n",
    );

    out.push_str("| # | 日期 | 开始 | 类型 | 距离 | 时长 | 配速/均速 | 已录入 |\n");
    out.push_str("|---|---|---|---|---|---|---|---|\n");
    for (i, r) in runs.iter().enumerate() {
        let t = r
            .time
            .map(|t| t.format("%H:%M").to_string())
            .unwrap_or_else(|| "-".into());
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} km | {} | {} | {} |\n",
            i + 1,
            r.date.format("%Y-%m-%d"),
            t,
            r.sport.label(),
            km_number(r.km()),
            format_duration(r.duration_secs),
            format_pace_or_speed(r.sport, r.km(), r.duration_secs),
            match marks.get(i).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                Some(note) => format!("✔ {note}"),
                None => "☐".to_string(),
            }
        ));
    }
    out.push_str(&format!(
        "\n合计：{} 条，{} km，{}。\n",
        runs.len(),
        km_number(total_km),
        format_duration(total_secs)
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 认得出粘贴的中文记录() {
        let text = "2025-03-16 07:40 跑步 10.00 km 1:02:30\n\
                    2025/04/02 06:10 半程马拉松 21.10km 1小时52分30秒";
        let p = parse(text);
        assert!(p.bad.is_empty(), "不该有认不出的：{:?}", p.bad);
        assert_eq!(p.runs.len(), 2);
        assert_eq!(
            p.runs[0].date,
            NaiveDate::from_ymd_opt(2025, 3, 16).unwrap()
        );
        assert!((p.runs[0].km() - 10.0).abs() < 0.001);
        assert_eq!(p.runs[0].duration_secs, 3750);
        assert_eq!(p.runs[1].duration_secs, 6750);
        assert_eq!(p.runs[1].sport, Sport::Running);
    }

    #[test]
    fn 认得出csv行与表头() {
        let text = "日期,运动类型,距离(公里),时长,平均配速\n\
                    2025-05-01 06:30,跑步,5.00,00:28:15,5'39\"\n";
        let p = parse(text);
        assert_eq!(p.runs.len(), 1);
        assert_eq!(p.runs[0].duration_secs, 1695);
        assert!((p.runs[0].km() - 5.0).abs() < 0.001);
        // 表头里「日期」不能被当成数据
        assert!(p.bad.is_empty());
    }

    #[test]
    fn 两段冒号按配速反推成时分() {
        // 咕咚有的导出把 1 小时 52 分写成 1:52
        let p = parse("2025-06-08 05:50 跑步 21.10 1:52");
        assert_eq!(p.runs.len(), 1);
        assert_eq!(p.runs[0].duration_secs, 6720, "1:52 应理解成 1 小时 52 分");
    }

    #[test]
    fn 米和公里都认() {
        let p = parse("2025-06-09 19:00 跑步 5000m 25:00\n2025-06-10 19:00 跑步 5公里 26:30");
        assert_eq!(p.runs.len(), 2);
        assert!((p.runs[0].km() - 5.0).abs() < 0.001);
        assert!((p.runs[1].km() - 5.0).abs() < 0.001);
    }

    #[test]
    fn 没日期的行会说明原因而不是瞎猜() {
        let p = parse("跑步 10 公里 50 分钟");
        assert!(p.runs.is_empty());
        assert_eq!(p.bad.len(), 1);
        assert!(p.bad[0].1.contains("日期"), "要说清缺什么：{:?}", p.bad);
    }
}
