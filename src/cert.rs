//! 成绩单识别：图片 → 一场比赛的结构化记录。
//!
//! 解决的是「我没有会员、导不出轨迹，但我想让佳明里有这几场马拉松」这件事。
//! 成绩单上一共就四样有用的东西：赛事、日期、距离、净成绩。识别出来之后
//! 既能生成手动录入清单，也能（登录后）直接写进 Garmin Connect。
//!
//! 识别用 macOS 自带的 Vision 框架，**不上传图片、不需要 API Key**。
//! 第一次用会现场编译一个几十行的小程序（几秒钟），之后复用。

use crate::activity::manual::{self, ManualRun};
use crate::activity::model::{Sport, km_number};
use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

/// 随二进制一起带上的识别程序源码。
const OCR_SOURCE: &str = include_str!("../scripts/ocr.swift");
/// 改动识别程序或输出格式时把这个数字加一，旧的缓存会自动作废。
const OCR_VERSION: u32 = 2;

/// 一行识别结果。坐标是 0~1 的相对值，原点在左下角。
pub struct Line {
    pub y: f64,
    pub x: f64,
    pub text: String,
}

/// 一场比赛的关键信息。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Certificate {
    pub race: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub start_time: Option<NaiveTime>,
    pub distance_m: f64,
    pub duration_secs: u32,
    #[serde(default)]
    pub bib: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub source: String,
    /// 已经写进 Connect 的时间（本地时间字符串）。有值就不再重复上传，
    /// 否则同一条成绩单跑两遍就会在 Connect 里堆两条一样的活动。
    #[serde(default)]
    pub uploaded_at: Option<String>,
    /// Connect 返回的活动编号，写回来方便对账和手动核对。
    #[serde(default)]
    pub activity_id: Option<String>,
}

impl Certificate {
    pub fn km(&self) -> f64 {
        self.distance_m / 1000.0
    }

    /// 是不是同一条记录：同一天、距离差不到 500 米。
    pub fn is_same_race(&self, other: &Certificate) -> bool {
        self.date == other.date && (self.distance_m - other.distance_m).abs() < 500.0
    }

    pub fn is_uploaded(&self) -> bool {
        self.uploaded_at.is_some()
    }

    pub fn summary(&self) -> String {
        let t = self
            .start_time
            .map(|t| t.format("%H:%M").to_string())
            .unwrap_or_else(|| "--:--".into());
        format!(
            "{}  {} {}  {} km  {}",
            self.date.format("%Y-%m-%d"),
            t,
            self.race,
            km_number(self.km()),
            manual::format_duration(self.duration_secs)
        )
    }

    fn to_manual_run(&self) -> ManualRun {
        ManualRun::new(
            self.date,
            self.start_time,
            Sport::Running,
            self.distance_m,
            self.duration_secs,
            format!("{}（来自成绩单 {}）", self.race, self.source),
        )
    }
}

/// 把识别结果按行拼起来：同一水平线附近的碎块算一行，从左到右连成
/// 「净计时成绩 3:52:10」，这样标签和数值就不会错配。
pub fn group_rows(lines: &[Line]) -> Vec<String> {
    let mut sorted: Vec<&Line> = lines.iter().collect();
    // y 越大越靠上，先看上面的
    sorted.sort_by(|a, b| b.y.partial_cmp(&a.y).unwrap_or(std::cmp::Ordering::Equal));

    let mut rows: Vec<(f64, Vec<&Line>)> = Vec::new();
    for line in sorted {
        match rows.last_mut() {
            Some((y, group)) if (line.y - *y).abs() <= 0.012 => group.push(line),
            _ => rows.push((line.y, vec![line])),
        }
    }

    rows.into_iter()
        .map(|(_, mut group)| {
            group.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
            group
                .iter()
                .map(|l| l.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// 从若干行文字里抠出一场比赛。字段缺了要明确说缺什么，别猜。
///
/// `date_hint` 是给人补的：不少证书只印了「2026 西安马拉松」，日期在赛事
/// 官网上、不印在证书上。这种情况不要瞎猜一个日期，让人用 `--date` 指定。
pub fn extract(
    rows: &[String],
    source: &str,
    date_hint: Option<NaiveDate>,
    start_hint: Option<NaiveTime>,
) -> Result<Certificate> {
    let date = rows
        .iter()
        .find_map(|r| find_date(r))
        .or(date_hint)
        // 只说现象，别乱猜原因：日期可能是没印，也可能是压在红章底下。
        // 具体怎么补，由调用方（main.rs）给出下一步命令。
        .context("没认出比赛日期")?;

    let duration_secs = pick_duration(rows)
        .context("没认出成绩。成绩单上要有「净计时成绩 3:52:10」或「枪声成绩 3:55:41」")?;

    let distance_m = pick_distance(rows).context(
        "没认出距离。成绩单上要有「42.195 公里」，或者至少写明「全程马拉松 / 半程马拉松」",
    )?;

    let start_time = rows
        .iter()
        .find(|r| contains_any(r, &["起跑", "发枪", "开始时间"]))
        .and_then(|r| find_clock(r))
        .or(start_hint);

    let race = pick_race(rows).unwrap_or_else(|| "马拉松".to_string());
    let bib = find_field(rows, &["参赛号码", "号码布", "参赛号", "bib"], is_bib);
    let name = find_field(rows, &["选手姓名", "姓名", "选手"], is_person_name);

    Ok(Certificate {
        race,
        date,
        start_time,
        distance_m,
        duration_secs,
        bib,
        name,
        source: source.to_string(),
        uploaded_at: None,
        activity_id: None,
    })
}

fn contains_any(row: &str, keys: &[&str]) -> bool {
    let lower = row.to_lowercase();
    keys.iter().any(|k| lower.contains(&k.to_lowercase()))
}

/// 取标签后面那一截，去掉冒号、顿号这类分隔。
fn value_after(row: &str, labels: &[&str]) -> Option<String> {
    for label in labels {
        if let Some(pos) = row.find(label) {
            let rest = row[pos + label.len()..]
                .trim_start_matches([' ', ':', '：', '、', '|', '-', '\t'])
                .trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

/// 找一个单值字段（姓名、参赛号这类）。
///
/// 证书有两种版式：一种是「净计时成绩 3:52:10」写在同一行；另一种是填表式，
/// 标签在上、值在下，而且右边的分段表会跟标签并到一行
/// （「参赛号码 15KM 01:12:35」）。所以先在标签所在行找像样的值，
/// 找不到就往下看一行 —— 不能因为标签行里有别的列，就把「15KM」当参赛号。
fn find_field(rows: &[String], labels: &[&str], ok: fn(&str) -> bool) -> Option<String> {
    let i = rows.iter().position(|r| contains_any(r, labels))?;
    for (offset, row) in rows[i..].iter().take(4).enumerate() {
        let first_row: String;
        let hay: &str = if offset == 0 {
            first_row = value_after(row, labels).unwrap_or_default();
            &first_row
        } else {
            row.as_str()
        };
        if let Some(v) = hay
            .split_whitespace()
            .map(|t| t.trim_matches(|c: char| ":：,，、.。()（）".contains(c)))
            .find(|t| ok(t))
        {
            return Some(v.to_string());
        }
    }
    None
}

/// 参赛号：字母数字混排、带数字，但别把分段表的「15KM」当号码。
fn is_bib(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && t.len() <= 12
        && t.chars().all(|c| c.is_ascii_alphanumeric())
        && t.chars().any(|c| c.is_ascii_digit())
        && !t.to_uppercase().ends_with("KM")
        && !t.to_uppercase().ends_with('H')
}

/// 人名：两到六个汉字，或者纯英文字母（QIAO PENGJUN 会被拆成两个词，取前一个）。
/// 表格里的「分段点」「净计时」也是两三个汉字，得挡掉。
fn is_person_name(s: &str) -> bool {
    const NOT_NAME: [&str; 12] = [
        "分段", "成绩", "排名", "项目", "号码", "终点", "起点", "用时", "时间", "姓名", "选手",
        "计时",
    ];
    let t = s.trim();
    if NOT_NAME.iter().any(|w| t.contains(w)) {
        return false;
    }
    let cjk = t.chars().count();
    if (2..=6).contains(&cjk) && t.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return true;
    }
    t.len() >= 2 && t.len() <= 24 && t.chars().all(|c| c.is_ascii_alphabetic())
}

/// 成绩优先取「净计时 / 净成绩 / 芯片」，其次「枪声 / 大会」，最后随便一个时间。
fn pick_duration(rows: &[String]) -> Option<u32> {
    let tiers: [&[&str]; 3] = [
        &["净计时", "净成绩", "芯片", "net"],
        &["枪声", "大会成绩", "官方成绩", "gun"],
        &[],
    ];
    for tier in tiers {
        for row in rows {
            if !tier.is_empty() && !contains_any(row, tier) {
                continue;
            }
            // 先把日期里的数字排除掉，免得把 2026 当成绩
            if find_date(row).is_some() && !contains_any(row, &["成绩", "计时"]) {
                continue;
            }
            if let Some(v) = find_hms(row) {
                return Some(v);
            }
        }
    }
    None
}

fn pick_distance(rows: &[String]) -> Option<f64> {
    // 有分段表的时候，「5km 00:24:38」这类途中点会被读成「这场比赛 5 公里」，
    // 所以先判断有没有分段表，再决定要不要相信带时间的距离行。
    let split_table = has_split_table(rows);

    // 0. 「项目：半程组」这一行最可靠：距离就是赛项本身，不会被分段表带偏。
    //    鄂尔多斯那证书的分段表里「5公里」和它的计时被分到了两行，光看那行
    //    就是个没有时间的 5 公里，整场比赛于是被读成 5 公里。
    for row in rows {
        let l = row.to_lowercase();
        if !(l.contains("项目") || l.contains("event")) {
            continue;
        }
        if is_full(&l) {
            return Some(42_195.0);
        }
        if is_half(&l) {
            return Some(21_097.5);
        }
    }

    // 1. 明确写了「42.195 公里」
    for row in rows {
        // 「平均时速 11.24km/h」「平均配速 00:05:21/km」里也有 km，
        // 但那是速度/配速，照字面读会把 11.24 当成 11 公里的比赛
        if is_speed_or_pace(row) || is_split_row(row) {
            continue;
        }
        if split_table && (count_clocks(row) > 0 || is_bare_round_distance(row)) {
            // 分段表的途中点：有的带时间、有的只剩一个「5公里」。
            // 后者不算比赛距离——宁可报「没认出距离」，也别把全马记成 5 公里。
            continue;
        }
        if contains_any(row, &["公里", "km", "千米"]) {
            if let Some(v) = manual::parse_distance_m(row) {
                if (1000.0..=200_000.0).contains(&v) {
                    return Some(v);
                }
            }
        }
    }
    // 2. 写了项目名（全程 / 半程优先，免得「全程」里也含「程」）
    for row in rows {
        if is_full(&row.to_lowercase()) {
            return Some(42_195.0);
        }
    }
    for row in rows {
        if is_half(&row.to_lowercase()) {
            return Some(21_097.5);
        }
    }
    // 3. 只写了「马拉松项目成绩证书」——证书抬头已经说清是哪个项目了
    for row in rows {
        let l = row.to_lowercase();
        if l.contains("马拉松") || l.contains("marathon") {
            return Some(42_195.0);
        }
    }
    None
}

/// 成绩单里有没有分段表。西马这种证书会列 5km/10km/…/终点 的累计时间，
/// 一眼看去全是「5km」「40km」，不能当成比赛距离。
fn has_split_table(rows: &[String]) -> bool {
    rows.iter().filter(|r| count_clocks(r) > 0).count() >= 3
}

/// 一行里有几个 h:mm:ss 形式的时间。
fn count_clocks(row: &str) -> usize {
    row.split_whitespace()
        .filter(|t| {
            let t = t.trim_matches(|c: char| !c.is_ascii_digit() && c != ':');
            let parts: Vec<&str> = t.split(':').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
        .count()
}

/// 速度 / 配速行：11.24km/h、00:05:21/km、5'30"/km。
fn is_speed_or_pace(row: &str) -> bool {
    let l = row.to_lowercase();
    l.contains("km/h")
        || l.contains("km／h")
        || l.contains("/km")
        || l.contains("／km")
        || l.contains("配速")
        || l.contains("时速")
        || l.contains("speed")
        || l.contains("pace")
}

/// 分段点行：带「分段 / split / 终点」字样的表头或汇总行。
fn is_split_row(row: &str) -> bool {
    let l = row.to_lowercase();
    l.contains("分段") || l.contains("split") || l.contains("终点") || l.contains("finish")
}

fn is_full(l: &str) -> bool {
    l.contains("全程") || l.contains("全马") || l.contains("full marathon")
}

fn is_half(l: &str) -> bool {
    l.contains("半程") || l.contains("半马") || l.contains("half marathon")
}

/// 单独一行的「5公里 / 10km / 20 千米」——分段表的途中点常长这样。
///
/// 只在已经确认有分段表时才用：真正的 5 公里、10 公里比赛证书也长这样，
/// 没有分段表就照常认。两者的区别不在于字面，而在于旁边有没有那张表。
fn is_bare_round_distance(row: &str) -> bool {
    let l = row.trim().to_lowercase();
    let rest = ["公里", "千米", "km"]
        .iter()
        .find_map(|unit| l.strip_suffix(unit))
        .map(str::trim);
    let Some(num) = rest else {
        return false;
    };
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    matches!(
        num.parse::<f64>().unwrap_or(0.0),
        5.0 | 10.0 | 15.0 | 20.0 | 25.0 | 30.0 | 35.0 | 40.0
    )
}

fn pick_race(rows: &[String]) -> Option<String> {
    // 标题行：含「马拉松」且不是「全程马拉松 42.195 公里」这种纯项目行。
    // 只按「谁最长」挑会吃亏：证书顶部一排赞助商 logo 识别出来是乱码，
    // 跟赛事名挤在同一行，拼起来就成了「西安马拉松赛 度小满 映西当田110合」。
    let mut best: Option<(&String, i32)> = None;
    for row in rows {
        if !row.contains("马拉松") {
            continue;
        }
        // 「项目 男子全程马拉松 42.195公里」是项目描述，不是赛事名
        let head = row.trim_start();
        let is_project_only = head.starts_with("男子")
            || head.starts_with("女子")
            || head.starts_with("全程")
            || head.starts_with("半程")
            || head.starts_with("项目")
            || row.contains("证书")
            || row.to_lowercase().contains("certificate")
            || row.contains("公里")
            || row.to_lowercase().contains("km");
        if is_project_only {
            continue;
        }
        // 横排三列的证书，OCR 会把「参赛号码：」「比赛项目：马拉松」「枪声成绩：
        // 04:03:13」粘成一行。它含「马拉松」又够长，原本分最高，直接被当成赛事名
        // 写进 Connect——名字错了比没认出来更难发现，所以这里直接排除而不是扣分：
        // 扣了分它仍可能是唯一候选，照样被选中。
        //
        // 只数全角冒号。半角的都在时间里（03:46:39），数进去会误伤
        // 「枪声成绩：03:46:39 2026兰州新区马拉松」——那一行的后半截才是真名字
        // （赛会名和成绩栏挨得近，被并成了一行）。
        let colons = row.matches('：').count();
        if colons >= 2 {
            continue;
        }
        let score = race_score(row);
        match best {
            Some((_, b)) if b >= score => {}
            _ => best = Some((row, score)),
        }
    }
    best.map(|(r, _)| {
        // 赛会名和成绩栏挨得近时会被并成一行：「枪声成绩：03:46:39 2026兰州新区马拉松」。
        // 名字总在最后一个标签后面，取冒号之后那截再清理。
        let name_part = r.rsplit('：').next().unwrap_or(r);
        let name = clean_tokens(name_part);
        // 不少证书把年份单独排成一行（「2026」在赛事名左边），
        // 拼起来才是「2026度小满西安马拉松赛」，不然光看名字不知道哪一届
        match find_year(rows) {
            Some(y) if !name.contains(&y) => format!("{y}{name}"),
            _ => name,
        }
    })
    .filter(|s| !s.is_empty())
}

/// 给每行赛事名打分：写成「××马拉松赛」的最像正名；混进数字乱码的扣分。
fn race_score(row: &str) -> i32 {
    let mut score = 0;
    if row.contains("马拉松赛") {
        score += 10;
    }
    // 正名的结尾就是赛事名称本身，后面跟着别的字多半是拼进了 logo
    let tail = row.trim_end();
    if tail.ends_with('赛') || tail.ends_with("马拉松") {
        score += 5;
    }
    // 印章上的「××马拉松赛组委会」也含「马拉松赛」，但那是公章不是标题
    const ORG: [&str; 8] = [
        "组委会",
        "委员会",
        "协会",
        "公司",
        "集团",
        "银行",
        "主办",
        "承办",
    ];
    if ORG.iter().any(|w| row.contains(w)) || tail.ends_with('会') {
        score -= 30;
    }
    if looks_garbled(row) {
        score -= 20;
    }
    // 名字长一点通常更完整（「度小满西安马拉松赛」优于「西安马拉松赛」），
    // 但超过十二个字就不再加分，免得把拼进来的元素也算成"更详细"
    score += row.chars().count().min(12) as i32 - 6;
    score
}

/// OCR 把 logo 认成文字时，常常是「田110合」这种「汉字-数字-汉字」的串。
/// 注意「2026兰州马拉松」是正常的年份+名称，数字在开头，不算乱码。
fn looks_garbled(row: &str) -> bool {
    let chars: Vec<char> = row.chars().collect();
    chars.windows(3).any(|w| {
        w[1].is_ascii_digit()
            && !w[0].is_ascii()
            && !w[2].is_ascii()
            && !w[0].is_whitespace()
            && !w[2].is_whitespace()
    })
}

/// 把一行拆成词，丢掉数字夹汉字的乱码串，再把中文直接连起来（中文不加空格）。
fn clean_tokens(row: &str) -> String {
    let mut out = String::new();
    for token in row.split_whitespace() {
        let t = token.trim_matches(|c: char| "•·|　-—".contains(c));
        if t.is_empty()
            || looks_garbled(t)
            || t.chars().all(|c| c.is_ascii_digit())
            // 时间戳（03:46:39）也别混进名字里。它全是数字和冒号，但比纯数字多两个冒号，
            // 上一条拦不住。
            || t.chars().all(|c| c.is_ascii_digit() || c == ':')
            || t.chars().all(|c| c.is_ascii_punctuation())
        {
            continue;
        }
        let needs_space = out
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric())
            && t.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
        if needs_space {
            out.push(' ');
        }
        out.push_str(t);
    }
    out
}

/// 单独成行或行首的四位年份。
fn find_year(rows: &[String]) -> Option<String> {
    rows.iter().find_map(|r| {
        r.split_whitespace().find_map(|t| {
            let t = t.trim_matches(|c: char| !c.is_alphanumeric());
            if t.len() == 4 && t.chars().all(|c| c.is_ascii_digit()) {
                let y: i32 = t.parse().ok()?;
                (2000..=2100).contains(&y).then(|| t.to_string())
            } else {
                None
            }
        })
    })
}

fn find_date(row: &str) -> Option<NaiveDate> {
    // 2026年9月20日 / 2026-09-20 / 2026/9/20 / 2026.09.20
    let cleaned: String = row
        .chars()
        .map(|c| match c {
            '年' | '/' | '.' | '月' => '-',
            '日' => ' ',
            _ => c,
        })
        .collect();
    for token in cleaned.split_whitespace() {
        // 「（20269月19日」这种前面带个括号的，先把两头的非数字削掉，
        // 否则括号会占住年份的位置，四位年份对不上。
        let parts: Vec<&str> = token
            .split('-')
            .map(|p| p.trim_matches(|c: char| !c.is_ascii_digit()))
            .filter(|p| !p.is_empty())
            .collect();
        if let Some(date) = parts.windows(3).find_map(|w| date_from(w[0], w[1], w[2])) {
            return Some(date);
        }
        // 「年」被印得太淡、被 OCR 直接吞掉时，「2026年9月19日」会变成「20269月19日」，
        // 清理后是「20269-19」——只有两段，四位年份和月份粘在一个数字里。
        // 这不是猜：四位年份 + 一位或两位月份，拆开仍是合法日期才算数。
        if parts.len() == 2
            && (5..=6).contains(&parts[0].len())
            && parts[0].chars().all(|c| c.is_ascii_digit())
        {
            if let Some(date) = date_from(&parts[0][..4], &parts[0][4..], parts[1]) {
                return Some(date);
            }
        }
    }
    None
}

/// 三段都站得住才算日期。
///
/// 年份限 1990..=2100：证书不会印 2109 年，而粘在一起的数字（如「21097-5」）会冒充年份。
/// 月日必须两位数以内且真能组成日期——13 月、40 日这种直接被日历挡回去。
fn date_from(y: &str, m: &str, d: &str) -> Option<NaiveDate> {
    if y.len() != 4 || m.is_empty() || m.len() > 2 || d.is_empty() || d.len() > 2 {
        return None;
    }
    let y: i32 = y.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    let d: u32 = d.parse().ok()?;
    if !(1990..=2100).contains(&y) {
        return None;
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

/// 找 h:mm:ss 形式的成绩。
fn find_hms(row: &str) -> Option<u32> {
    for token in row.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_ascii_digit() && c != ':');
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty())
        {
            let h: u32 = parts[0].parse().ok()?;
            let m: u32 = parts[1].parse().ok()?;
            let s: u32 = parts[2].parse().ok()?;
            if m < 60 && s < 60 && h < 30 {
                return Some(h * 3600 + m * 60 + s);
            }
        }
    }
    None
}

/// 找 07:30 这种时刻（时长已经在别处取过了，这里只认 ≤ 23 的两段）。
fn find_clock(row: &str) -> Option<NaiveTime> {
    for token in row.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_ascii_digit() && c != ':');
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() == 2
            && parts
                .iter()
                .all(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        {
            let h: u32 = parts[0].parse().ok()?;
            let m: u32 = parts[1].parse().ok()?;
            if h < 24 && m < 60 {
                return NaiveTime::from_hms_opt(h, m, 0);
            }
        }
    }
    None
}

/// 跑一次识别。第一次会编译那个小程序，之后直接用。
pub fn ocr_image(home: &Path, image: &Path) -> Result<Vec<Line>> {
    let bin = ensure_ocr_bin(home)?;
    let out = Command::new(&bin)
        .arg(image)
        .output()
        .with_context(|| format!("调用识别程序失败（{}）", bin.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("这张图没读出来：{}", err.trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_ocr_output(&text))
}

fn parse_ocr_output(text: &str) -> Vec<Line> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let y = it.next()?.parse::<f64>().ok()?;
            let x = it.next()?.parse::<f64>().ok()?;
            let text = it.next()?.trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(Line { y, x, text })
            }
        })
        .collect()
}

/// 把识别程序编译出来并缓存。缓存按版本号命名，升级后旧的自然没用。
fn ensure_ocr_bin(home: &Path) -> Result<PathBuf> {
    let dir = home.join("cache");
    std::fs::create_dir_all(&dir).context("建不了缓存目录 ~/.ferry/cache")?;
    let bin = dir.join(format!("ocr-v{OCR_VERSION}"));

    if bin.exists() {
        return Ok(bin);
    }
    if cfg!(not(target_os = "macos")) {
        bail!("成绩单识别目前只在 macOS 上用（依赖系统自带的文字识别）");
    }

    let src = dir.join("ocr.swift");
    std::fs::write(&src, OCR_SOURCE).context("写识别程序源码失败")?;

    let output = match Command::new("swiftc")
        .args(["-O", "-o"])
        .arg(&bin)
        .arg(&src)
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "没装 Swift 命令行工具，识别图片这一步用不了。\
             装一下：命令行执行 xcode-select --install，然后重试；\
             着急的话可以先用 ferry run manual 手动抄。"
        ),
        Err(e) => bail!("编译识别程序失败：{e}"),
    };
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("编译识别程序失败：{}", err.trim());
    }
    Ok(bin)
}

/// 累积的成绩单记录存在这儿，重复识别同一场会覆盖而不是堆两条。
pub fn store_path(home: &Path) -> PathBuf {
    home.join("runs").join("races.json")
}

pub fn load_store(home: &Path) -> Vec<Certificate> {
    let path = store_path(home);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// 加一条：同一天、距离相同的算同一场，用新的覆盖旧的。
///
/// 「已写入 Connect」这类状态不算识别结果，重新识别一次不能把它抹掉，
/// 否则再跑一遍 `--upload` 就会往 Connect 里塞第二条一样的活动。
pub fn upsert(home: &Path, cert: &Certificate) -> Result<()> {
    let mut all = load_store(home);
    let mut cert = cert.clone();
    if let Some(old) = all.iter().find(|c| c.is_same_race(&cert)) {
        cert.uploaded_at = cert.uploaded_at.or_else(|| old.uploaded_at.clone());
        cert.activity_id = cert.activity_id.or_else(|| old.activity_id.clone());
        cert.bib = cert.bib.or_else(|| old.bib.clone());
        cert.name = cert.name.or_else(|| old.name.clone());
        // 起跑时间是证书上常有、偶尔没有的东西。上次用 --start 补过的话，
        // 这次重新识别（又没给 --start）不该把它清空。
        cert.start_time = cert.start_time.or(old.start_time);
    }
    all.retain(|c| !c.is_same_race(&cert));
    all.push(cert);
    all.sort_by_key(|c| c.date);
    save_store(home, &all)
}

/// 记下「这场已经写进 Connect 了」。找不到对应记录就什么都不做。
pub fn mark_uploaded(
    home: &Path,
    date: NaiveDate,
    distance_m: f64,
    activity_id: Option<&str>,
) -> Result<()> {
    let mut all = load_store(home);
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
    let mut hit = false;
    for c in &mut all {
        if c.date == date && (c.distance_m - distance_m).abs() < 500.0 {
            c.uploaded_at = Some(now.clone());
            c.activity_id = activity_id.map(str::to_string);
            hit = true;
        }
    }
    if hit {
        save_store(home, &all)?;
    }
    Ok(())
}

fn save_store(home: &Path, all: &[Certificate]) -> Result<()> {
    let path = store_path(home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(all)?)?;
    Ok(())
}

/// 还没进 Connect 的那几场，按手机 App 的填写顺序排好，直接打在屏幕上。
///
/// 清单是个文件，用户未必会打开；这句话跑完就在眼前，照着填完就完事。
/// 全部写进去了就返回空串，调用方不打印。
pub fn render_fill_guide(certs: &[Certificate]) -> String {
    let pending: Vec<&Certificate> = certs.iter().filter(|c| !c.is_uploaded()).collect();
    if pending.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    out.push_str("\n还没进佳明账号。这一步只能在电脑网页上做——手机 App 里没有入口：\n\n");
    out.push_str(&format!("  {}\n\n", manual::WEB_FILL_STEPS));
    out.push_str("  类型选「跑步」，下面每组数字对应一次「保存」：\n\n");
    for (i, c) in pending.iter().enumerate() {
        // 没印起跑时刻就按项目的统一默认值，别在这儿另写一个字面量
        let (start, guessed) = match c.start_time {
            Some(t) => (t.format("%H:%M").to_string(), false),
            None => (
                crate::util::default_start_time()
                    .format("%H:%M")
                    .to_string(),
                true,
            ),
        };
        out.push_str(&format!("  【{}】{}\n", i + 1, c.race));
        // 「（按默认）」四个字很重要：不然用户会以为这是从成绩单上认出来的
        let mark = if guessed {
            "（没印，按默认）"
        } else {
            ""
        };
        out.push_str(&format!(
            "       日期 {} ｜ 开始 {}{} ｜ 距离 {} km ｜ 时长 {}\n",
            c.date.format("%Y-%m-%d"),
            start,
            mark,
            km_number(c.km()),
            manual::format_duration(c.duration_secs)
        ));
    }
    // 到这儿就够了。别在最后再塞「可选高级功能」——那是给不耐烦的人添负担。
    out.push_str("\n填完就完事了。\n");
    out
}

/// 把所有成绩单渲染成一张可打印的清单。
pub fn render_checklist(certs: &[Certificate]) -> String {
    let runs: Vec<ManualRun> = certs.iter().map(|c| c.to_manual_run()).collect();
    let marks: Vec<String> = certs
        .iter()
        .map(|c| match (&c.uploaded_at, &c.activity_id) {
            (Some(_), Some(id)) => format!("已写入 #{id}"),
            (Some(_), None) => "已写入".to_string(),
            (None, _) => String::new(),
        })
        .collect();
    let mut text = manual::render_with_title_marks(&runs, "比赛成绩 · 手动录入清单", &marks);

    let done = certs.iter().filter(|c| c.is_uploaded()).count();
    if done > 0 {
        text.push_str(&format!(
            "\n> 其中 {done} 场已经写进 Connect，剩下的照着上面填一次就行。\n"
        ));
    }

    // 补上参赛号这类手填时用不到、但对账有用的信息
    text.push_str("\n## 原始识别结果（对账用）\n\n");
    for c in certs {
        let bib = c.bib.as_deref().unwrap_or("-");
        let state = match (&c.uploaded_at, &c.activity_id) {
            (Some(at), Some(id)) => format!("｜已写入 #{id}（{at}）"),
            (Some(at), None) => format!("｜已写入（{at}）"),
            (None, _) => String::new(),
        };
        text.push_str(&format!(
            "- {} {}｜参赛号 {}{}｜来源 {}\n",
            c.date.format("%Y-%m-%d"),
            c.race,
            bib,
            state,
            c.source
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<String> {
        text.lines().map(|s| s.trim().to_string()).collect()
    }

    #[test]
    fn 同一行的标签和数值会拼起来() {
        let lines = vec![
            Line {
                y: 0.258,
                x: 0.302,
                text: "3:52:10".into(),
            },
            Line {
                y: 0.255,
                x: 0.102,
                text: "净计时成绩".into(),
            },
            Line {
                y: 0.822,
                x: 0.417,
                text: "完赛证书".into(),
            },
        ];
        let rows = group_rows(&lines);
        assert_eq!(rows[0], "完赛证书");
        assert_eq!(rows.last().unwrap(), "净计时成绩 3:52:10");
    }

    #[test]
    fn 从证书文字里抠出关键字段() {
        let r = rows(
            "完赛证书
2026兰州马拉松•全程马拉松
参赛号 A10382
选手姓名 乔鹏军
比赛日期 2026年9月20日
起跑时间 07:30
项目 男子全程马拉松 42.195公里
枪声成绩 3:55:41
净计时成绩 3:52:10",
        );
        let c = extract(&r, "cert.png", None, None).unwrap();
        assert_eq!(c.date, NaiveDate::from_ymd_opt(2026, 9, 20).unwrap());
        assert_eq!(
            c.duration_secs,
            3 * 3600 + 52 * 60 + 10,
            "要取净成绩，不是枪声成绩"
        );
        assert!((c.km() - 42.195).abs() < 0.01);
        assert_eq!(c.start_time, NaiveTime::from_hms_opt(7, 30, 0));
        assert_eq!(c.bib.as_deref(), Some("A10382"));
        assert!(c.race.contains("兰州马拉松"), "赛事名：{}", c.race);
    }

    #[test]
    fn 年字被吞掉也能认出日期() {
        // 鄂尔多斯那张证书右下角印的是「2026年9月19日」，
        // OCR 把「年」吞了、左边还多吐一个括号，读成「（20269月19日」。
        assert_eq!(
            find_date("（20269月19日"),
            NaiveDate::from_ymd_opt(2026, 9, 19)
        );
        assert_eq!(
            find_date("202610月25日"),
            NaiveDate::from_ymd_opt(2026, 10, 25),
            "两位月份同样要认"
        );
        assert_eq!(
            find_date("2026年9月19日"),
            NaiveDate::from_ymd_opt(2026, 9, 19),
            "完整写法不能被这条规则带坏"
        );
    }

    #[test]
    fn 数字凑不成日期就不硬凑() {
        assert_eq!(find_date("202613月40日"), None, "13 月 40 日不是日期");
        assert_eq!(find_date("21097-5"), None, "2109 年不像成绩单上的日期");
        assert_eq!(find_date("完赛证书"), None);
    }

    #[test]
    fn 只有半马项目名也能定距离() {
        let r = rows(
            "2026西安马拉松
半程马拉松
净成绩 1:42:05
2026年10月25日",
        );
        let c = extract(&r, "x.png", None, None).unwrap();
        assert!((c.km() - 21.0975).abs() < 0.01);
        assert_eq!(c.duration_secs, 6125);
    }

    #[test]
    fn 真证书_西马_没有印刷日期也不被时速和分段骗到() {
        // 2026 度小满西安马拉松的真实证书，按识别出的行序贴进来。
        // 这张证书三个坑：① 没印日期 ② 印了「平均时速 11.24km/h」
        // ③ 有 5km/21.0975km 分段表 —— 后两条一旦误读，距离就成了 11 公里或 5 公里。
        let r = rows(
            "2026XIAN MARATHON
西安马拉松赛
2026
度小满西安马拉松赛
马拉松项目成绩证书
MARATHON CERTIFICATE
姓名：乔鹏军
参赛号码： C23928
枪时成绩： 03:51:54
净计时成绩：03:45:04
平均配速： 00:05:21/km
平均时速： 11.24km/h
分段成绩（净计时）NET SPLIT TIME
05km 00:24:38 00:24:38
21.0975km 01:48:55
40km 03:33:13
终点 FINISH 03:45:04",
        );
        let err = extract(&r, "ximg.jpg", None, None).unwrap_err();
        // 这里只负责说清「缺什么」；「怎么补」那句可复制的命令由命令行层生成，
        // 因为它才知道真实的文件路径（tests/cli.rs 里断言那一句）。
        assert!(
            format!("{err:#}").contains("没认出比赛日期"),
            "要说清是缺日期：{err:#}"
        );

        let hint = NaiveDate::from_ymd_opt(2026, 10, 25);
        let c = extract(&r, "ximg.jpg", hint, None).unwrap();
        assert!(
            (c.km() - 42.195).abs() < 0.01,
            "不能把时速或分段当距离：{} km",
            c.km()
        );
        assert_eq!(
            c.duration_secs,
            3 * 3600 + 45 * 60 + 4,
            "要取净计时，不是枪时"
        );
        assert_eq!(c.bib.as_deref(), Some("C23928"), "参赛号别切出个「码：」");
        assert_eq!(c.name.as_deref(), Some("乔鹏军"));
        assert!(c.race.contains("度小满西安马拉松赛"), "赛事名：{}", c.race);
        assert!(c.race.starts_with("2026"), "年份要带上：{}", c.race);
    }

    #[test]
    fn 分段表里的距离不会被当成比赛距离() {
        let r = rows(
            "完赛证书
2026年10月25日
马拉松项目
05km 00:24:38 00:24:38
10km 00:49:17 00:24:39
15km 01:14:41 00:25:24
净计时成绩 03:45:04",
        );
        let c = extract(&r, "x.png", None, None).unwrap();
        assert!((c.km() - 42.195).abs() < 0.01, "{} km", c.km());
    }

    /// 鄂尔多斯半马的真实证书：分段表里「5公里」和它的计时被分到了两行，
    /// 那行就只剩一个光秃秃的「5公里」——原来的代码把它当成了整场比赛的距离。
    #[test]
    fn 真证书_鄂尔多斯_光秃秃的五公里是分段不是赛程() {
        let r = rows(
            "蒙泰・2026
鄂尔多斯半程马拉松
姓名： 乔
项目： 半程组
枪声成绩： 01:41:09
净计时成绩： 01:40:49
分段成绩（Net Split Time）（净计时）
5公里
10公里 00:46:58 00:23:42 Gun Time 名
15公里 01:11:38 00:24:40 性别排名Gender Place
20公里 01:35:43 00:24:05 Net Time 名
01:40:49 00:05:06 枪声成绩 305
赛事总管： RACE DIRECTOR
王鸿宇 （20269月19日",
        );
        // 这行是 OCR 的原样输出：少了「年」字、前面多一个括号。
        // 以前这里必须靠 --date 人肉补，现在应当自己读出来。
        let c = extract(&r, "ordos.jpg", None, None).unwrap();
        assert_eq!(
            c.date,
            NaiveDate::from_ymd_opt(2026, 9, 19).unwrap(),
            "「（20269月19日」要能读成 2026-09-19"
        );
        assert!(
            (c.km() - 21.0975).abs() < 1e-6,
            "半马不是 5 公里：{} km",
            c.km()
        );
        assert_eq!(c.duration_secs, 3600 + 40 * 60 + 49, "要净计时 1:40:49");
    }

    /// 没有「项目」行时，靠标题里的 half marathon 兜底；
    /// 途中点「5公里」照样要被排除。
    #[test]
    fn 没有项目行也能靠标题认出半马() {
        let r = rows(
            "MENGTAI HALF MARATHON 鄂尔多斯半程马拉松
净计时成绩： 01:40:49
5公里
10公里 00:46:58 00:23:42
15公里 01:11:38 00:24:40
20公里 01:35:43 00:24:05
2026年9月19日",
        );
        let c = extract(&r, "x.png", None, None).unwrap();
        assert!((c.km() - 21.0975).abs() < 1e-6, "{} km", c.km());
    }

    /// 真正的 5 公里比赛证书：没有分段表，那个「5公里」就是赛程本身。
    #[test]
    fn 五公里比赛不会被误伤() {
        let r = rows(
            "2026城市欢乐跑
项目：5公里
净计时成绩 00:25:10
2026年9月1日",
        );
        let c = extract(&r, "x.png", None, None).unwrap();
        assert!((c.km() - 5.0).abs() < 1e-6, "{} km", c.km());
    }

    #[test]
    fn 缺日期时明确说缺什么() {
        let r = rows("完赛证书\n净计时成绩 3:52:10\n42.195公里");
        let err = extract(&r, "x.png", None, None).unwrap_err();
        assert!(format!("{err:#}").contains("日期"), "要说清缺什么：{err:#}");
    }

    #[test]
    fn 真证书_榆林_填表版式也能取对姓名和号码() {
        // 2026 宝源·金澜榆林马拉松：标签在上、值在下，右栏分段表和标签并成一行。
        // 坑：①「参赛号码」那行混着「15KM 01:12:35」 ②「姓名」下面先是表头「分段点」
        // ③ 底部印章「2026榆林马拉松赛组委会」也含「马拉松赛」
        let r = rows(
            "2026宝源-金澜榆林马拉松
2026年9月26日
成绩证书
CERTIFICATE
姓名 分段成绩（净计时）
分段点 每5KM用时
乔鹏军 5KM 00:24:12 00:24:12
10KM 00:48:07 00:23:56
参赛号码 15KM 01:12:35 00:24:28
B11272 20KM 01:37:24 00:24:50
21.0975KM 01:42:43
比赛项目 25KM 02:02:15 00:24:50
马拉松 35KM 02:52:07 00:25:11
枪声成绩 40KM 03:18:18 00:26:12
终点 03:30:02
03:31:46
净计时成绩 枪声成绩 372 名 枪声成绩 404 名
03:30:02 净计时成绩 363 名 净计时成绩 395 名
2026檢林马拉松赛森会",
        );
        let c = extract(&r, "yulin.jpg", None, None).unwrap();
        assert_eq!(c.date, NaiveDate::from_ymd_opt(2026, 9, 26).unwrap());
        assert_eq!(c.duration_secs, 3 * 3600 + 30 * 60 + 2);
        assert!((c.km() - 42.195).abs() < 0.01);
        assert_eq!(c.bib.as_deref(), Some("B11272"), "别把分段表的 15KM 当号码");
        assert_eq!(
            c.name.as_deref(),
            Some("乔鹏军"),
            "别把表头「分段点」当姓名"
        );
        assert_eq!(c.race, "2026宝源-金澜榆林马拉松", "印章上的组委会不是标题");
    }

    #[test]
    fn 同一天同距离重复识别只留一条() {
        let home = tempfile::tempdir().unwrap();
        let mut c = Certificate {
            race: "2026兰州马拉松".into(),
            date: NaiveDate::from_ymd_opt(2026, 9, 20).unwrap(),
            start_time: None,
            distance_m: 42195.0,
            duration_secs: 13930,
            bib: None,
            name: None,
            source: "a.png".into(),
            uploaded_at: None,
            activity_id: None,
        };
        upsert(home.path(), &c).unwrap();
        c.duration_secs = 13900;
        upsert(home.path(), &c).unwrap();
        let all = load_store(home.path());
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].duration_secs, 13900);
    }

    #[test]
    fn 重复识别不会抹掉已写入的记号() {
        let home = tempfile::tempdir().unwrap();
        let mut c = Certificate {
            race: "2026度小满西安马拉松赛".into(),
            date: NaiveDate::from_ymd_opt(2026, 10, 18).unwrap(),
            start_time: NaiveTime::from_hms_opt(7, 30, 0),
            distance_m: 42195.0,
            duration_secs: 13504,
            bib: Some("C23928".into()),
            name: Some("乔鹏军".into()),
            source: "ximg.jpg".into(),
            uploaded_at: None,
            activity_id: None,
        };
        upsert(home.path(), &c).unwrap();
        mark_uploaded(home.path(), c.date, c.distance_m, Some("998877")).unwrap();

        // 再识别一次同一张证书：号码和起跑时间都没认出来，但「已写入」必须留着
        c.bib = None;
        c.start_time = None;
        c.duration_secs = 13509;
        upsert(home.path(), &c).unwrap();

        let all = load_store(home.path());
        assert_eq!(all.len(), 1);
        assert!(all[0].is_uploaded(), "已写入的记号不能被覆盖掉");
        assert_eq!(all[0].activity_id.as_deref(), Some("998877"));
        assert_eq!(all[0].bib.as_deref(), Some("C23928"), "旧号码要沿用");
        assert_eq!(
            all[0].start_time,
            NaiveTime::from_hms_opt(7, 30, 0),
            "上次补过的起跑时间不能被清空"
        );
        assert_eq!(all[0].duration_secs, 13509, "成绩要以新识别的为准");
    }

    fn cert_for(race: &str, day: u32, uploaded: bool) -> Certificate {
        Certificate {
            race: race.into(),
            date: NaiveDate::from_ymd_opt(2026, 10, day).unwrap(),
            start_time: NaiveTime::from_hms_opt(7, 30, 0),
            distance_m: 42195.0,
            duration_secs: 13504,
            bib: None,
            name: None,
            source: "a.png".into(),
            uploaded_at: uploaded.then(|| "2026-11-18 12:00".to_string()),
            activity_id: uploaded.then(|| "1".to_string()),
        }
    }

    /// 回归（变异测试抓出来的，数据安全级）：同一天 + 距离相近，两个条件必须同时成立。
    ///
    /// 把 `&&` 改成 `||`，判据就变成「同一天就算同一场」或者「距离一样就算同一场」。
    /// 榆林和西马都是全马、距离只差几百米、日期不同——一旦按 `||` 判，
    /// 两场会被并成一条，账号里少一场马拉松，而且几个月都发现不了。
    #[test]
    fn same_race_needs_both_same_day_and_close_distance() {
        let a = cert_for("榆林马拉松", 26, false);

        // 同一天，但一个全马一个半马
        let same_day_far = Certificate {
            distance_m: 21100.0,
            ..cert_for("半程马拉松", 26, false)
        };
        // 距离一样，但差了一周
        let other_day_close = cert_for("西安马拉松", 18, false);

        assert!(a.is_same_race(&a.clone()), "自己当然算同一场");
        assert!(
            !a.is_same_race(&same_day_far),
            "同一天但距离差一半，不能算同一场"
        );
        assert!(
            !a.is_same_race(&other_day_close),
            "距离一样但不同天，不能算同一场"
        );
    }

    /// 回归：500 米是「同一场」的硬边界，差正好 500 米要算两场。
    #[test]
    fn exactly_five_hundred_meters_apart_is_a_different_race() {
        let a = cert_for("榆林马拉松", 26, false);
        let b = Certificate {
            distance_m: 42195.0 + 500.0,
            ..cert_for("榆林马拉松", 26, false)
        };
        assert!(!a.is_same_race(&b), "差正好 500 米，按两场算");
    }

    /// 回归：summary 是屏幕上唯一一行给用户看的摘要，不能是空串。
    ///
    /// 距离要写出 42.195，不是 42.20——马拉松就是 42.195 公里，舍成两位
    /// 看着像多记了 5 米，用户会以为工具把距离算错了。
    #[test]
    fn summary_shows_date_time_race_distance_and_duration() {
        let s = cert_for("榆林马拉松", 26, false).summary();
        for want in ["2026-10-26", "07:30", "榆林马拉松", "42.195 km", "3:45:04"] {
            assert!(s.contains(want), "摘要里少了「{want}」：{s}");
        }
        assert!(!s.contains("42.20 km"), "别再舍成 42.20：{s}");
    }

    /// 填表指引只该点名「还没进去」的那几场，已经写进去的别再让人填一遍。
    #[test]
    fn 填表指引只列还没进账号的比赛() {
        let guide = render_fill_guide(&[
            cert_for("榆林马拉松", 18, false),
            cert_for("西安马拉松", 19, true),
        ]);

        assert!(guide.contains("榆林马拉松"), "要列出待填的那场：\n{guide}");
        assert!(
            !guide.contains("西安马拉松"),
            "已经写进账号的不该再让人填：\n{guide}"
        );
        assert!(
            guide.contains("所有活动"),
            "要写全入口路径（只写「右上 +」会在首页找不到按钮）：\n{guide}"
        );
        assert!(
            guide.contains("App 里没有入口"),
            "用户实测 App 里找不到，必须提前说明，别让人白翻：\n{guide}"
        );
        assert!(guide.contains("3:45:04"), "要给出能照着抄的时长：\n{guide}");
        assert!(guide.contains("07:30"), "要给出起跑时间：\n{guide}");
    }

    /// 全写进去了就别再啰嗦，调用方据此不打印。
    #[test]
    fn 全部写进去就不打印填表指引() {
        let guide = render_fill_guide(&[cert_for("榆林马拉松", 18, true)]);
        assert!(guide.is_empty(), "没有待填的就不该有提示：\n{guide}");
    }

    #[test]
    fn 清单里已写入的那场会打勾() {
        let home = tempfile::tempdir().unwrap();
        let c = Certificate {
            race: "2026宝源-金澜榆林马拉松".into(),
            date: NaiveDate::from_ymd_opt(2026, 9, 26).unwrap(),
            start_time: None,
            distance_m: 42195.0,
            duration_secs: 12602,
            bib: Some("B11272".into()),
            name: None,
            source: "yulin.jpg".into(),
            uploaded_at: None,
            activity_id: None,
        };
        upsert(home.path(), &c).unwrap();
        let before = render_checklist(&load_store(home.path()));
        assert!(before.contains("☐"), "还没上传应该是空勾：\n{before}");

        mark_uploaded(home.path(), c.date, c.distance_m, Some("123456")).unwrap();
        let after = render_checklist(&load_store(home.path()));
        assert!(
            after.contains("✔ 已写入 #123456"),
            "上传后要打勾：\n{after}"
        );
        assert!(!after.contains("☐"), "不该还有空勾：\n{after}");
    }
    /// 回归：填表指引里的「开始」，必须和真正上传时用的默认值一致。
    ///
    /// 之前指引写死 07:30、上传按 08:00，同一场比赛屏幕上和账号里能对不上。
    /// 这种不一致用户查不出来，只会觉得「怎么跟我填的不一样」。
    #[test]
    fn 没印起跑时刻时用统一默认值并标出来() {
        let mut c = cert_for("榆林马拉松", 18, false);
        c.start_time = None;
        let guide = render_fill_guide(&[c]);

        let expect = crate::util::default_start_time()
            .format("%H:%M")
            .to_string();
        assert!(
            guide.contains(&expect),
            "要用项目统一的默认值 {expect}：\n{guide}"
        );
        assert!(
            guide.contains("按默认"),
            "要说明这个时间不是从成绩单认出来的：\n{guide}"
        );
    }

    /// 横排三列的证书，OCR 会把「参赛号码：」「比赛项目：马拉松」「枪声成绩：
    /// 04:03:13」粘成一行。那行含「马拉松」又够长，原本得分最高，会被当成赛事名
    /// 写进 Connect。名字错了比没认出来更难发现——宁可用占位名让人来补。
    #[test]
    fn 三列标签粘成一行时不算赛事名() {
        let rows = vec![
            "参赛号码：比赛项目：马拉松枪声成绩：04:03:13".to_string(),
            "2026年6月21日".to_string(),
            "42.195公里".to_string(),
            "净计时成绩 04:00:44".to_string(),
        ];
        let c = extract(&rows, "jyg.jpg", None, None).unwrap();
        assert_eq!(c.race, "马拉松", "标签串不能当名字，宁可给占位：{}", c.race);
        assert!(!c.race.contains('：'), "名字里不该有冒号：{}", c.race);
    }

    /// 正常的赛事名只有一个冒号都没有，不能被上面的规则误伤。
    #[test]
    fn 正常赛事名不会被冒号规则排除() {
        let rows = vec![
            "2026度小满西安马拉松赛".to_string(),
            "2026年10月18日".to_string(),
            "42.195公里".to_string(),
            "净计时成绩 03:45:04".to_string(),
        ];
        let c = extract(&rows, "xian.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026度小满西安马拉松赛");
    }

    /// 名字里已经带了年份，就别再拼一遍——不然会变成「20262026西安马拉松」。
    #[test]
    fn 名字里已有年份时不再重复拼() {
        let rows = vec![
            "2026西安马拉松赛".to_string(),
            "2026年10月18日".to_string(),
            "42.195公里".to_string(),
            "净计时成绩 03:45:04".to_string(),
        ];
        let c = extract(&rows, "xian.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026西安马拉松赛", "年份被拼了两遍：{}", c.race);
        assert_eq!(c.race.matches("2026").count(), 1, "{}", c.race);
    }

    /// 一长一短两个候选时选长的（「度小满西安马拉松赛」比「西安马拉松赛」完整）。
    #[test]
    fn 赛事名选更完整的那条() {
        let rows = vec![
            "西安马拉松赛".to_string(),
            "2026度小满西安马拉松赛".to_string(),
            "2026年10月18日".to_string(),
            "42.195公里".to_string(),
            "净计时成绩 03:45:04".to_string(),
        ];
        let c = extract(&rows, "xian.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026度小满西安马拉松赛", "该选更完整的：{}", c.race);
    }

    /// 赛会名和成绩栏挨得近时会被并成一行：「枪声成绩：03:46:39 2026兰州新区马拉松」。
    /// 上一版把时间里的两个半角冒号也数进「标签行」判据，这一行被判成几列粘连、
    /// 直接排除，名字只好落到印章的「组委会…海亮」上。名字错比认不出更危险。
    #[test]
    fn 成绩栏和赛会名并成一行时取后半截() {
        let rows = vec![
            "枪声成绩：03:46:39 2026兰州新区马拉松".to_string(),
            "兰州新区马拉松组發会 界G9｜回界M②賀阳学校HAILIANG海亮".to_string(),
            "2026.08.30".to_string(),
            "42.195公里".to_string(),
            "净成绩：03:43:01".to_string(),
        ];
        let c = extract(&rows, "lzxq.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026兰州新区马拉松", "名字里混进了标签：{}", c.race);
        assert!(!c.race.contains(':'), "时间不该进名字：{}", c.race);
    }

    /// 时间戳不能混进赛事名（clean_tokens 的过滤）。
    #[test]
    fn 时间戳不会被当成赛事名的一部分() {
        let rows = vec![
            "2026兰州新区马拉松".to_string(),
            "枪声成绩：03:46:39".to_string(),
            "2026.08.30".to_string(),
            "42.195公里".to_string(),
            "净成绩：03:43:01".to_string(),
        ];
        let c = extract(&rows, "lzxq.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026兰州新区马拉松");
    }

    /// 年份单独占一行时才该拼；名字里已经有了就别再拼一次。
    /// 这条用独立的「2026」行——只写在「2026年10月18日」里，find_year 认不出来。
    #[test]
    fn 独立的年份行只拼一次() {
        let rows = vec![
            "2026".to_string(),
            "2026西安马拉松赛".to_string(),
            "2026年10月18日".to_string(),
            "42.195公里".to_string(),
            "净计时成绩 03:45:04".to_string(),
        ];
        let c = extract(&rows, "xian.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026西安马拉松赛", "年份拼了两遍：{}", c.race);
    }

    /// 时间戳混在名字前面（没带全角冒号，所以不会被 rsplit 截掉）时，
    /// clean_tokens 必须把它丢掉，不能并进赛事名。
    #[test]
    fn 时间戳即使不带标签也要丢掉() {
        let rows = vec![
            "03:46:39 2026兰州新区马拉松".to_string(),
            "2026.08.30".to_string(),
            "42.195公里".to_string(),
            "净计时成绩 03:43:01".to_string(),
        ];
        let c = extract(&rows, "lzxq.jpg", None, None).unwrap();
        assert_eq!(c.race, "2026兰州新区马拉松", "时间混进名字：{}", c.race);
    }
}
