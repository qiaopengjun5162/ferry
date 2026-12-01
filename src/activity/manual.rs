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

    // 「配速 5:30」：标签后面那个才是配速值，不能当时长或距离用。
    // 否则一张只有配速列的导出表，会被读成「10 公里跑了 5 分 30 秒」。
    let mut skip_next = false;
    for chunk in &chunks {
        let c = chunk.trim().trim_matches('"').trim();
        if is_pace(c) {
            skip_next = !c.chars().any(|ch| ch.is_ascii_digit());
            continue;
        }
        if std::mem::take(&mut skip_next) || c.is_empty() {
            continue;
        }
        if date.is_none()
            && let Some((d, t)) = parse_date(c)
        {
            date = Some(d);
            time = t;
            continue;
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

    // 两段冒号有歧义：「1:52」可能是 1 小时 52 分，也可能是 1 分 52 秒。
    // 只有「不可信」的时长（两段冒号）才需要猜；带小时/秒或三段的已经是明文。
    // 这里不用再判 `dur_weak.is_some()`：上面 `ok_or` 已经保证两者至少有一个，
    // 所以「strong 是 None」等价于「weak 有值」。
    if dur_strong.is_none() {
        duration_secs = resolve_two_part_clock(duration_secs, distance_m);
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

/// 人类路跑配速的合理区间：2:30 ~ 15:00 每公里。
///
/// 比 2:30/km 快，那是自行车或者接力赛的分段计时；比 15:00/km 慢，那是散步。
/// 落在区间外不是「成绩离谱」，是**这个读法不对**——换另一种读法再判一次。
const PACE_MIN_SECS_PER_KM: f64 = 150.0;
const PACE_MAX_SECS_PER_KM: f64 = 900.0;

/// 解「1:52」这种两段冒号的歧义。
///
/// 两种读法：
/// - 分:秒 → `a*60 + b`，也就是解析器现在的原值；
/// - 时:分 → `a*3600 + b*60`，**正好是原值的 60 倍**（不用把 a、b 拆出来重拼）。
///
/// 判据只有一个：哪个读法的配速落在人类区间里就用哪个。两个区间相差 60 倍，
/// 不可能同时成立，所以先试 60 倍那个就够了。
/// 都不成立就原样返回——静默改成离谱的值，比留着原始数字更难发现。
fn resolve_two_part_clock(duration_secs: u32, distance_m: f64) -> u32 {
    let per_km = distance_m / 1000.0;
    let as_hm = duration_secs.saturating_mul(60);
    let pace = f64::from(as_hm) / per_km;
    if (PACE_MIN_SECS_PER_KM..=PACE_MAX_SECS_PER_KM).contains(&pace) {
        as_hm
    } else {
        duration_secs
    }
}

/// 把一行切成小块。逗号/竖线/分号是 csv 的分隔，空格是人手抄时的分隔，
/// 但「21.1 km」这种数字和单位分开的要把它们粘回去，否则数字会变成没单位的。
fn split_chunks(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for piece in line.split([',', '\t', '|', ';', '；', '，']) {
        for word in piece.split_whitespace() {
            if let Some(last) = out.last_mut() {
                // 「1小时 52分 30秒」「1h 52m 30s」被空格拆开的时长，粘回去。
                // 不粘的话「52分」会被单独当成 52 分钟丢掉小时，或者更糟：
                // 「52m」被当成 52 米距离，变成「1 小时跑了 52 米」。
                if in_duration_chain(last) && is_duration_tail(word) {
                    last.push_str(word);
                    continue;
                }
                if is_unit_word(word) {
                    last.push_str(word);
                    continue;
                }
                // 「2026-11-14 06:30」这种日期和时间被空格拆开的，粘回去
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

/// 这一块已经开了个时长串的头（「1h」「1小时」「1h52m」「52分」），
/// 后面跟的分钟/秒还能接着往里写。以数字开头才算，避免把 "half" 这种词算进去。
fn in_duration_chain(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_digit())
        && (s.contains('时') || s.contains('h') || s.contains("min") || s.contains('分'))
}

/// 「52m」「30s」「52分」「30秒」：纯数字 + 时长单位。
fn is_duration_tail(w: &str) -> bool {
    ["分钟", "min", "分", "秒", "m", "s"].iter().any(|unit| {
        w.strip_suffix(unit)
            .is_some_and(|head| !head.is_empty() && head.chars().all(|c| c.is_ascii_digit()))
    })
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

/// 这个块像不像「数量」（距离或时长）。带单位的块永远不是日期。
fn looks_like_quantity(s: &str) -> bool {
    let l = s.to_lowercase();
    l.contains("km")
        || l.contains('米')
        || l.contains("min")
        || l.contains("hour")
        || l.contains('时')
        || l.contains('分')
        || l.contains('秒')
        || l.ends_with('h')
        || l.ends_with('s')
}

/// 日期分隔符。`-`、`/`、`年月日` 是；只用 `.` 的只有 2026.11.14 这种带年份的才算。
fn has_date_separator(s: &str) -> bool {
    if s.contains('-') || s.contains('/') || s.contains('年') || s.contains('月') {
        return true;
    }
    let nums = numbers_in(s);
    nums.len() >= 3 && nums[0] >= 1900
}

/// 日期判据。**只认「看得出来的日期」**：带年、或带 `-` / `/` / 年月日。
///
/// 以前是「一个块里有两个数字就当日期」，看着宽松，实际把三种常见东西都吃了：
///
/// - `10.5`（距离，公里）→ 10 月 5 日
/// - `06:30`（时刻）→ 6 月 30 日，**真正的日期被丢掉**，一行错成另一天
/// - `5.5km`（带单位的距离）→ 同上，而且这块被消费掉，整行报「找不到距离」
///
/// 后两种不是「解析失败」，是**静默写错**：CSV 列顺序换成「时间,日期,类型」
/// 就会把 2025-03-16 的一天跑记到 2026-06-30 去。宁可让人写 `3/16`。
fn parse_date(s: &str) -> Option<(NaiveDate, Option<NaiveTime>)> {
    if looks_like_quantity(s) || !has_date_separator(s) {
        return None;
    }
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
    if !cur.is_empty()
        && let Ok(v) = cur.parse::<i64>()
    {
        out.push(v);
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
            && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()))
        {
            // 空段（`1::30`）这里放行，下面的长度比对会挡住：空串 parse 失败被
            // filter_map 丢掉，长度就对不上了。长度比对还顺带挡住溢出
            // （`9999999999:00` 的 parse::<u32> 会失败），所以两处都不能少。
            let v: Vec<u32> = parts.iter().filter_map(|p| p.parse().ok()).collect();
            if v.len() != parts.len() {
                return None;
            }
            return match v.len() {
                3 => hms_secs(i64::from(v[0]), i64::from(v[1]), i64::from(v[2])).map(|s| (s, true)),
                _ => hms_secs(0, i64::from(v[0]), i64::from(v[1])).map(|s| (s, false)),
            };
        }
        return None;
    }

    // 1小时52分30秒 / 1h52m30s / 52分30秒 / 45分钟 / 90秒
    let has_hour = t.contains('时') || t.contains('h');
    let has_cn = t.contains('分') || t.contains('秒');
    let has_en = t.contains("min") || t.ends_with('s');
    // 「1h52m30s」里的 m 是分钟。但单独一个「52m」是 52 米（见 parse_distance），
    // 所以只有前面已经出现过小时，才把结尾的 m 当分钟——不然会把距离吃成时长。
    let m_is_minute = t.contains('分') || t.contains("min") || (has_hour && t.contains('m'));
    if !has_cn && !has_en && !has_hour {
        return None;
    }
    let nums = numbers_in(t);
    if nums.is_empty() {
        return None;
    }

    let mut h: i64 = 0;
    let mut m: i64 = 0;
    let mut s: i64 = 0;
    let mut matched = false;
    if has_hour {
        h = nums.first().copied().unwrap_or(0);
        matched = true;
    }
    if m_is_minute {
        m = if matched {
            nums.get(1).copied().unwrap_or(0)
        } else {
            nums.first().copied().unwrap_or(0)
        };
        matched = true;
    }
    if t.contains('秒') || t.ends_with('s') {
        s = if matched {
            *nums.last().unwrap_or(&0)
        } else {
            nums[0]
        };
        matched = true;
    }
    if !matched {
        return None;
    }
    let secs = hms_secs(h, m, s)?;
    if secs > 0 { Some((secs, true)) } else { None }
}

/// 时、分、秒合成秒数。用 i64 累加再收敛到 u32：这里的输入是**任意文本**，
/// 一列 20 位的「时长」在 u32 里会直接溢出——debug 构建 panic，release 构建
/// 悄悄绕回一个离谱的小数字。溢出就返回 None，让它落到「找不到时长」，
/// 而不是一边 panic 一边写错数据。
fn hms_secs(h: i64, m: i64, s: i64) -> Option<u32> {
    let total = h
        .checked_mul(3600)?
        .checked_add(m.checked_mul(60)?)?
        .checked_add(s)?;
    u32::try_from(total).ok()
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

    // ------------------------------------------------------------ 日期判据
    //
    // 这一组盯的是「静默写错日期」：不报错、表也照出，但日期是另一天。
    // 上传之后在 Connect 里看是合法活动，只有本人知道那天没跑。

    #[test]
    fn 日期只认带分隔符的写法() {
        let d = |y, m, dd| Some(NaiveDate::from_ymd_opt(y, m, dd).unwrap());
        assert_eq!(parse_date("2025-03-16").map(|x| x.0), d(2025, 3, 16));
        assert_eq!(parse_date("2025/04/02").map(|x| x.0), d(2025, 4, 2));
        assert_eq!(parse_date("2025年3月16日").map(|x| x.0), d(2025, 3, 16));
        // 点分隔但带年份：2026.11.14 是日期写法
        assert_eq!(parse_date("2026.11.14").map(|x| x.0), d(2026, 11, 14));

        // 只写月日：按今年算。这几条各带一种分隔符（- / 年月 日），
        // 合着写的话，改坏任意一种还有别的兜着。
        let year = chrono::Local::now().date_naive().year();
        assert_eq!(parse_date("3/16").map(|x| x.0), d(year, 3, 16));
        assert_eq!(parse_date("10-05").map(|x| x.0), d(year, 10, 5));
        assert_eq!(parse_date("3月16日").map(|x| x.0), d(year, 3, 16));
        assert_eq!(parse_date("3月16").map(|x| x.0), d(year, 3, 16));
    }

    #[test]
    fn 距离和时刻都不是日期() {
        // 这几条是「两个数字」但根本不是日期。以前一律按「月.日」认。
        for s in [
            "10.5",   // 10.5 公里
            "5.5",    // 5.5 公里
            "06:30",  // 时刻
            "10.5km", // 带单位的距离
            "5000m",  //
            "52min",  // 时长
            "45分钟", //
            "1h52m",  //
        ] {
            assert!(parse_date(s).is_none(), "这不是日期：{s}");
        }
    }

    #[test]
    fn 日期后面的时刻要读出来() {
        let d = NaiveDate::from_ymd_opt(2025, 3, 16).unwrap();
        assert_eq!(
            parse_date("2025-03-16 07:40"),
            Some((d, NaiveTime::from_hms_opt(7, 40, 0)))
        );
        assert_eq!(
            parse_date("2025-03-16 23:59"),
            Some((d, NaiveTime::from_hms_opt(23, 59, 0)))
        );
        // 24 点不存在；60 分也不存在。宁可当「没写时刻」，别编一个。
        assert_eq!(parse_date("2025-03-16 24:00"), Some((d, None)));
        assert_eq!(parse_date("2025-03-16 07:60"), Some((d, None)));
    }

    #[test]
    fn 小数距离的行要能整行读出来() {
        // 「5.5km」曾被当成 5 月 5 日，整块被日期吃掉 → 报「找不到距离」。
        for (line, km, secs) in [
            ("2025-03-16 跑步 5.5km 32:00", 5.5, 1920),
            ("2025-03-16 跑步 5.5 32:00", 5.5, 1920),
            ("跑步 10.5km 58:00 2025-03-16", 10.5, 3480),
        ] {
            let p = parse(line);
            assert!(p.bad.is_empty(), "{line} 不该有认不出的：{:?}", p.bad);
            assert_eq!(p.runs.len(), 1, "{line}");
            let r = &p.runs[0];
            assert_eq!(
                r.date,
                NaiveDate::from_ymd_opt(2025, 3, 16).unwrap(),
                "{line}"
            );
            assert!((r.km() - km).abs() < 0.001, "{line} 距离是 {km}");
            assert_eq!(r.duration_secs, secs, "{line}");
        }
    }

    #[test]
    fn 开头的时刻不能顶替日期() {
        // CSV 列顺序是「时间,日期,类型,距离,时长」时，06:30 被读成 6 月 30 日，
        // 真正的 2025-03-16 被丢掉——日期错了但整行「成功」。
        let p = parse("06:30,2025-03-16,跑步,10,1:02:30");
        assert_eq!(p.runs.len(), 1, "{:?}", p.bad);
        assert_eq!(
            p.runs[0].date,
            NaiveDate::from_ymd_opt(2025, 3, 16).unwrap(),
            "日期不能被时刻顶掉"
        );
        assert_eq!(p.runs[0].duration_secs, 3750);
    }

    // ------------------------------------------------------------ 时长

    #[test]
    fn 缩写时长不能丢分钟() {
        assert_eq!(parse_duration_secs("1h52m"), Some(6720), "1 小时 52 分");
        assert_eq!(parse_duration_secs("1h52m30s"), Some(6750));
        assert_eq!(parse_duration_secs("1小时52分"), Some(6720));
        assert_eq!(parse_duration_secs("1小时52分30秒"), Some(6750));
        assert_eq!(parse_duration_secs("52分30秒"), Some(3150));
        assert_eq!(parse_duration_secs("45分钟"), Some(2700));
        assert_eq!(parse_duration_secs("90s"), Some(90));
        assert_eq!(parse_duration_secs("2h"), Some(7200));
    }

    #[test]
    fn 被空格拆开的时长要拼起来() {
        // 「1h 52m 30s」拆成三块：单独看「1h」只有 1 小时，「52m」是 52 米。
        // 拼不起来的话会得到「1 小时跑了 52 米」这种活动。
        for line in [
            "2025-03-16 跑步 10km 1h 52m 30s",
            "2025-03-16 跑步 10km 1小时 52分 30秒",
        ] {
            let p = parse(line);
            assert_eq!(p.runs.len(), 1, "{line}: {:?}", p.bad);
            assert_eq!(p.runs[0].duration_secs, 6750, "{line}");
            assert!((p.runs[0].km() - 10.0).abs() < 0.001, "{line}");
        }
    }

    #[test]
    fn 单独的米数还是米不是分钟() {
        // 「52m」没有小时在前，只能按距离认——把它当分钟会让 5000m 变成 5000 分钟。
        assert_eq!(parse_duration_secs("52m"), None);
        assert_eq!(parse_distance_m("52m"), Some(52.0));
        assert_eq!(parse_distance_m("5000m"), Some(5000.0));
    }

    #[test]
    fn 带单位的块一眼就认出来() {
        // 每个关键词各一条：合在 "10.5km" 里测，改坏任意一条都还有别的兜着。
        for s in [
            "10.5km", "5000米", "52min", "2hour", "1时", "45分", "30秒", "2h", "90s",
        ] {
            assert!(looks_like_quantity(s), "{s} 是数量，不是日期");
        }
        for s in ["2025-03-16", "3/16", "2025年3月16日"] {
            assert!(!looks_like_quantity(s), "{s} 是日期");
        }
    }

    #[test]
    fn 时长串的头尾判据() {
        for s in ["1h", "1小时", "1h52m", "52分", "2时"] {
            assert!(in_duration_chain(s), "{s} 开了个时长串的头");
        }
        for s in ["5km", "时", "half", "2025-03-16", "5.5"] {
            assert!(!in_duration_chain(s), "{s} 不是时长串的头");
        }
        for s in ["52m", "30s", "52分", "30秒", "52min", "5分钟"] {
            assert!(is_duration_tail(s), "{s} 能接在时长后面");
        }
        for s in ["m", "s", "分", "5km", "km", "5"] {
            assert!(!is_duration_tail(s), "{s} 只是单位或数字，不能单独接");
        }
    }

    #[test]
    fn 时长串不吞邻居的距离() {
        // 「1h 5km」：1h 是时长串的头，但 5km 不是时长尾巴，不能粘进去。
        // 粘成 "1h5km" 之后，5 会被当成 5 分钟（因为 km 里有 m），距离整块丢掉。
        let p = parse("2025-03-16 跑步 1h 5km");
        assert_eq!(p.runs.len(), 1, "{:?}", p.bad);
        assert_eq!(p.runs[0].duration_secs, 3600);
        assert!((p.runs[0].km() - 5.0).abs() < 0.001);
    }

    #[test]
    fn 配速的值不能当时长() {
        // 只有配速列、没有时长列的表，不能读成「10 公里跑了 5 分 30 秒」。
        let p = parse("2025-03-16 跑步 10km 配速 5:30");
        assert!(p.runs.is_empty(), "缺时长就该认不出来：{:?}", p.runs.len());
        assert!(p.bad[0].1.contains("时长"), "{:?}", p.bad);
    }

    // ------------------------------------------------------------ 判据本身

    #[test]
    fn 表头要同时有距离和时长两列() {
        for line in [
            "日期,运动类型,距离(公里),时长,平均配速",
            "日期 里程 用时",
            "date distance duration",
            "距离 duration", // 中英混写也见过
        ] {
            assert!(is_header(line), "这是表头：{line}");
        }
        for line in [
            "日期,运动类型,距离(公里)",
            "只看时长",
            "2025-03-16 跑步 5km 30:00",
        ] {
            assert!(!is_header(line), "这不是表头：{line}");
        }
    }

    #[test]
    fn 分隔线要跳过而不是当成坏行() {
        // 分隔线被当成数据，用户会看到一堆「找不到日期」的噪音，掩盖真正的错误。
        let text = "日期,距离,时长\n-----|-----|-----\n=======\n___\n2025-03-16 跑步 5km 30:00";
        let p = parse(text);
        assert_eq!(p.runs.len(), 1);
        assert!(p.bad.is_empty(), "{:?}", p.bad);
    }

    #[test]
    fn 每个单位词都要认() {
        for u in [
            "km", "KM", "Km", "公里", "千米", "m", "米", "h", "min", "分钟", "秒",
        ] {
            assert!(is_unit_word(u), "{u} 是单位词");
        }
        for u in ["k", "mile", "跑", "42.195"] {
            assert!(!is_unit_word(u), "{u} 不是单位词");
        }
    }

    #[test]
    fn 配速的每种写法都要认出来() {
        // 引号的四种写法各一条：合在 "5'30\"" 里测，换掉任意一种写法还有别的兜着。
        for s in [
            "配速",
            "5'30",
            "5′30",
            "5″30",
            "5:30\"",
            "PACE",
            "pace 5:30",
        ] {
            assert!(is_pace(s), "{s} 是配速");
        }
        for s in ["5km", "42.195公里", "2025-03-16"] {
            assert!(!is_pace(s), "{s} 不是配速");
        }
    }

    #[test]
    fn 时刻判据() {
        assert!(looks_like_clock("06:30"));
        assert!(looks_like_clock("6:5"));
        assert!(!looks_like_clock("07:40:00"), "三段是时长不是时刻");
        assert!(!looks_like_clock("123:45"), "三位小时不是时刻");
        assert!(!looks_like_clock("ab:cd"), "字母不是时刻");
        assert!(!looks_like_clock("0630"), "没有冒号不是时刻");
    }

    #[test]
    fn 日期后面的时刻越界就不填() {
        // 24 点、60 分都不存在：宁可 time 留空（表格里显示横杠），
        // 也不能写成 00:30——那是另一天的起跑时间。
        let a = parse("2025-03-16 24:30 跑步 5km 30:00");
        assert_eq!(a.runs[0].date.to_string(), "2025-03-16", "日期要保住");
        assert_eq!(a.runs[0].time, None, "24 点不存在");

        let b = parse("2025-03-16 07:60 跑步 5km 30:00");
        assert_eq!(b.runs[0].time, None, "60 分不存在");

        // 超长数字不能靠 `as u32` 截断成 0 点：4294967296 截断后正好是 0。
        let c = parse("2025-03-16 4294967296:30 跑步 5km 30:00");
        assert_eq!(c.runs[0].time, None, "截断不能变出一个假时刻");
    }

    #[test]
    fn 运动项目的每种写法都要认() {
        for (s, want) in [
            ("越野", Sport::TrailRunning),
            ("trail", Sport::TrailRunning),
            ("越野跑", Sport::TrailRunning), // 「跑」也在里面，越野优先
            ("跑步机", Sport::TreadmillRunning),
            ("treadmill", Sport::TreadmillRunning),
            ("跑", Sport::Running),
            ("run", Sport::Running),
            ("马拉松", Sport::Running),
            ("半马", Sport::Running),
            ("骑", Sport::Cycling),
            ("cycle", Sport::Cycling),
            ("bike", Sport::Cycling),
            ("徒步", Sport::Hiking),
            ("登山", Sport::Hiking),
            ("hike", Sport::Hiking),
            ("走", Sport::Walking),
            ("walk", Sport::Walking),
        ] {
            assert_eq!(sport_of(s), Some(want), "{s}");
        }
        assert_eq!(sport_of("游泳"), None);
        assert_eq!(
            parse("2025-03-16 游泳 2km 1:00:00").runs[0].sport,
            Sport::Running,
            "认不出就当跑步"
        );
    }

    #[test]
    fn 先到的距离和时长算数() {
        // 一行里出现两个候选值时，第一个是数据，后面多半是备注/配速。
        let p = parse("2025-03-16 跑步 5 6 32:00 33:00");
        assert_eq!(p.runs[0].duration_secs, 1920, "32:00 在前");
        assert!((p.runs[0].km() - 5.0).abs() < 0.001, "5 在前");

        // 带单位的也一样，「5km 6km」取 5。
        let q = parse("2025-03-16 跑步 5km 6km 32:00");
        assert!(
            (q.runs[0].km() - 5.0).abs() < 0.001,
            "带单位时也是第一个算数"
        );
    }

    #[test]
    fn 两段冒号只在跑不通的时候才改读成时分() {
        // 10 公里 5 分 0 秒 → 30 秒/公里，人跑不出来；改读成 5 小时更离谱
        // （30 分钟/公里）。两种读法都不像跑步，保留原值，让人自己看一眼。
        assert_eq!(
            parse("2025-03-16 跑步 10公里 5:00").runs[0].duration_secs,
            300
        );

        // 10 公里 1:52 → 按「分:秒」是 11 秒/公里（F1 都做不到），按「时:分」
        // 是 11 分 12 秒/公里（快走偏慢跑），那就改成 6720 秒。
        assert_eq!(
            parse("2025-03-16 跑步 10公里 1:52").runs[0].duration_secs,
            6720
        );

        // 15:00/公里 是走路，属于人类区间——10 公里 2:30 必须是 2 小时 30 分，
        // 不是 2 分 30 秒（那是 40 km/h）。这一条卡的是区间上界是否包含。
        assert_eq!(
            parse("2025-03-16 跑步 10公里 2:30").runs[0].duration_secs,
            9000
        );
        // 刚过界（906 秒/公里）就不改了：原值是 2 分 31 秒，虽然离谱，
        // 但改成 2 小时 31 分同样是瞎猜。
        assert_eq!(
            parse("2025-03-16 跑步 10公里 2:31").runs[0].duration_secs,
            151
        );
    }

    #[test]
    fn 两段冒号的两种读法正好差六十倍() {
        // 这是整段判断的地基：a*3600 + b*60 == 60*(a*60 + b)。拆开算要除要取余，
        // 容易写错（`/` 写成 `%` 时 1:52 会变成 3660 秒）；直接用倍数关系就没有这层风险。
        for (dur, km) in [(112u32, 10.0), (300, 10.0), (1500, 21.1), (59, 0.5)] {
            let as_hm = resolve_two_part_clock(dur, km * 1000.0);
            assert!(
                as_hm == dur || as_hm == dur * 60,
                "{dur} 秒 / {km} 公里：只可能是原值或 60 倍，实际 {as_hm}"
            );
        }
    }

    #[test]
    fn 时长可信就不猜() {
        // 明文写了「分」「秒」或三段冒号，就是人说的意思，不许再按配速返工。
        // 25 分 00 秒跑 10 公里（2:30/km）是专业选手，不能被改成 25 小时。
        assert_eq!(
            parse("2025-03-16 跑步 10公里 25分00秒").runs[0].duration_secs,
            1500
        );
        // 两段冒号但配速本来就在区间里（4:30/km），也保持原值。
        assert_eq!(
            parse("2025-03-16 跑步 10公里 45:00").runs[0].duration_secs,
            2700
        );
    }

    #[test]
    fn 距离为零时不动时长() {
        // 距离缺失或写成 0 时没有配速可比，任何「返工」都是瞎猜。
        // （除零得到的是 inf，区间判断为假，自然走原值那条路——这里把它钉住。）
        assert_eq!(resolve_two_part_clock(112, 0.0), 112);
        assert_eq!(resolve_two_part_clock(6720, 0.0), 6720);
    }

    #[test]
    fn 不像时长的串直接拒绝() {
        assert_eq!(parse_duration_secs("1:2:3:4"), None, "四段不是时分秒");
        assert_eq!(parse_duration_secs("1::30"), None, "空段不算");
        assert_eq!(parse_duration_secs("0秒"), None, "0 秒不算时长");
        assert_eq!(parse_duration_secs("abc"), None);

        // 表格里混进来的长数字（ID 列、时间戳列）会撑爆 u32：以前 debug 构建
        // 在这里 panic（`attempt to multiply with overflow`），release 构建
        // 绕回一个离谱的小值。现在一律当「不是时长」。
        assert_eq!(parse_duration_secs("4294967295:00"), None, "分钟溢出");
        assert_eq!(parse_duration_secs("99999999:00:00"), None, "小时溢出");
        assert_eq!(parse_duration_secs("99999999999999999999小时"), None);
    }

    #[test]
    fn 只有年月不是完整日期() {
        // 少一天就报「找不到日期」，不能越界，也不能猜成 1 号。
        assert!(parse_date("2025-03").is_none());
        assert!(parse_date("2025年3月").is_none());
    }

    // ------------------------------------------------------------ 输出

    #[test]
    fn 时长格式化的每一档() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(59), "0:59");
        assert_eq!(format_duration(60), "1:00");
        assert_eq!(format_duration(3599), "59:59");
        assert_eq!(format_duration(3600), "1:00:00");
        assert_eq!(format_duration(3661), "1:01:01");
        assert_eq!(format_duration(3750), "1:02:30");
    }

    #[test]
    fn 配速格式化() {
        assert_eq!(format_pace(Some(339)), "5'39\"");
        assert_eq!(format_pace(Some(59)), "0'59\"");
        assert_eq!(format_pace(Some(3600)), "60'00\"");
        assert_eq!(format_pace(None), "-");
    }

    #[test]
    fn 骑行看均速跑步看配速() {
        // 把骑行硬换成配速会得到「2'28"/km」这种看不懂的数。
        assert_eq!(
            format_pace_or_speed(Sport::Cycling, 20.0, 3600),
            "20.0 km/h"
        );
        assert_eq!(format_pace_or_speed(Sport::Cycling, 20.0, 0), "-");
        assert_eq!(
            format_pace_or_speed(Sport::Cycling, 20.0, 1800),
            "40.0 km/h",
            "半小时 20 公里是 40 的均速，不是 20"
        );
        assert_eq!(format_pace_or_speed(Sport::Running, 10.0, 3750), "6'15\"");
        assert_eq!(format_pace_or_speed(Sport::Running, 0.0, 3750), "-");
    }

    #[test]
    fn 单条配速自己算() {
        let r = ManualRun::new(
            NaiveDate::from_ymd_opt(2025, 3, 16).unwrap(),
            None,
            Sport::Running,
            10_000.0,
            3750,
            String::new(),
        );
        assert_eq!(r.pace_secs_per_km(), Some(375));
        assert!((r.km() - 10.0).abs() < 0.001);

        let zero = ManualRun::new(
            NaiveDate::from_ymd_opt(2025, 3, 16).unwrap(),
            None,
            Sport::Running,
            0.5,
            100,
            String::new(),
        );
        assert_eq!(zero.pace_secs_per_km(), None, "不到 1 米不算配速");

        // 正好 1 米要算：边界写成 `<` 还是 `<=` 差的就是这一类数据。
        let one = ManualRun::new(
            NaiveDate::from_ymd_opt(2025, 3, 16).unwrap(),
            None,
            Sport::Running,
            1.0,
            100,
            String::new(),
        );
        assert_eq!(one.pace_secs_per_km(), Some(100_000));
    }

    #[test]
    fn 清单要能对着填() {
        let p = parse("2025-03-16 07:40 跑步 10km 1:02:30\n2025-03-17 19:00 骑行 20km 1:00:00");
        let out = render(&p.runs);
        assert!(out.starts_with("# 旧跑步记录 · 手动录入清单\n\n"), "{out}");
        assert!(
            out.contains("共 2 条，合计 30.00 km，累计 2:02:30。"),
            "{out}"
        );
        assert!(
            out.contains("手机 App 里没有这个入口"),
            "别把人引到死路：{out}"
        );
        assert!(
            out.contains("| 1 | 2025-03-16 | 07:40 | 跑步 | 10.00 km | 1:02:30 | 6'15\" | ☐ |"),
            "{out}"
        );
        assert!(
            out.contains("| 2 | 2025-03-17 | 19:00 | 骑行 | 20.00 km | 1:00:00 | 20.0 km/h | ☐ |"),
            "{out}"
        );
        assert!(out.contains("合计：2 条，30.00 km，2:02:30。"), "{out}");
    }

    #[test]
    fn 已录入的条目要打勾() {
        let p = parse("2025-03-16 跑步 10km 1:00:00\n2025-03-17 跑步 5km 30:00");
        let marks = vec!["12345".to_string(), "   ".to_string()];
        let out = render_with_title_marks(&p.runs, "T", &marks);
        assert!(out.contains("✔ 12345"), "{out}");
        assert_eq!(out.matches('☐').count(), 1, "空白说明当作没录入：{out}");
    }

    #[test]
    fn 没有时间的那一行显示横杠() {
        let p = parse("2025-03-16 跑步 10km 1:00:00");
        let out = render(&p.runs);
        assert!(out.contains("| 1 | 2025-03-16 | - | 跑步 |"), "{out}");
    }

    #[test]
    fn gbk文本要能读() {
        let text = "2025-03-16 跑步 5km 30:00";
        let (gbk, _, _) = encoding_rs::GBK.encode(text);
        assert_eq!(decode_text(&gbk), text);
        assert_eq!(decode_text(text.as_bytes()), text, "UTF-8 原样返回");
    }
}
