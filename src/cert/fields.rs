//! 从一行行文字里抠字段：距离、成绩、赛事名、日期、起跑时刻。
//!
//! 这一层的原则是「能找到结构性证据才认」：分段表里的 5 公里不是赛程，
//! 速度行的 11.24km 不是距离，年份和月份粘在一起要先拆再交给日历验。

use crate::activity::manual;
use chrono::{NaiveDate, NaiveTime};

pub(crate) fn contains_any(row: &str, keys: &[&str]) -> bool {
    let lower = row.to_lowercase();
    keys.iter().any(|k| lower.contains(&k.to_lowercase()))
}

/// 取标签后面那一截，去掉冒号、顿号这类分隔。
pub(crate) fn value_after(row: &str, labels: &[&str]) -> Option<String> {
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
pub(crate) fn find_field(rows: &[String], labels: &[&str], ok: fn(&str) -> bool) -> Option<String> {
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
pub(crate) fn is_bib(s: &str) -> bool {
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
pub(crate) fn is_person_name(s: &str) -> bool {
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
pub(crate) fn pick_duration(rows: &[String]) -> Option<u32> {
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

pub(crate) fn pick_distance(rows: &[String]) -> Option<f64> {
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
        if contains_any(row, &["公里", "km", "千米"])
            && let Some(v) = manual::parse_distance_m(row)
            && (1000.0..=200_000.0).contains(&v)
        {
            return Some(v);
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
pub(crate) fn has_split_table(rows: &[String]) -> bool {
    rows.iter().filter(|r| count_clocks(r) > 0).count() >= 3
}

/// 一行里有几个 h:mm:ss 形式的时间。
pub(crate) fn count_clocks(row: &str) -> usize {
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
pub(crate) fn is_speed_or_pace(row: &str) -> bool {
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
pub(crate) fn is_split_row(row: &str) -> bool {
    let l = row.to_lowercase();
    l.contains("分段") || l.contains("split") || l.contains("终点") || l.contains("finish")
}

pub(crate) fn is_full(l: &str) -> bool {
    l.contains("全程") || l.contains("全马") || l.contains("full marathon")
}

pub(crate) fn is_half(l: &str) -> bool {
    l.contains("半程") || l.contains("半马") || l.contains("half marathon")
}

/// 单独一行的「5公里 / 10km / 20 千米」——分段表的途中点常长这样。
///
/// 只在已经确认有分段表时才用：真正的 5 公里、10 公里比赛证书也长这样，
/// 没有分段表就照常认。两者的区别不在于字面，而在于旁边有没有那张表。
pub(crate) fn is_bare_round_distance(row: &str) -> bool {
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

pub(crate) fn pick_race(rows: &[String]) -> Option<String> {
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
        // 负分说明这行更像公章（-30）或 OCR 乱码（-20），不是标题。
        // 宁可返回 None 让调用方兜底成「马拉松」，也别把「××马拉松赛组委会」
        // 写进 Connect——名字错了比没认出来更难发现。
        if score < 0 {
            continue;
        }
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
pub(crate) fn race_score(row: &str) -> i32 {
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
/// 注意「2026兰州马拉松」是正常的年份+名称，数字在开头，不算乱码；
/// 「西安 5 公里」是排版，空格隔开的也不算。
///
/// 数字中间可以是一串（`田110合` 有两个数字），所以不能只看紧邻的三字符——
/// 以前就是这么写的，注释举的例子自己都判不出来。
pub(crate) fn looks_garbled(row: &str) -> bool {
    let is_cjk = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    let chars: Vec<char> = row.chars().collect();
    chars.iter().enumerate().any(|(i, c)| {
        if !c.is_ascii_digit() {
            return false;
        }
        // 数字两边最近的非数字字符都是汉字才算乱码。
        let before = chars[..i].iter().rev().find(|c| !c.is_ascii_digit());
        let after = chars[i + 1..].iter().find(|c| !c.is_ascii_digit());
        matches!((before, after), (Some(b), Some(a)) if is_cjk(*b) && is_cjk(*a))
    })
}

/// 把一行拆成词，丢掉数字夹汉字的乱码串，再把中文直接连起来（中文不加空格）。
pub(crate) fn clean_tokens(row: &str) -> String {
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
pub(crate) fn find_year(rows: &[String]) -> Option<String> {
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

pub(crate) fn find_date(row: &str) -> Option<NaiveDate> {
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
            && let Some(date) = date_from(&parts[0][..4], &parts[0][4..], parts[1])
        {
            return Some(date);
        }
    }
    None
}

/// 三段都站得住才算日期。
///
/// 年份限 1990..=2100：证书不会印 2109 年，而粘在一起的数字（如「21097-5」）会冒充年份。
/// 月日必须两位数以内且真能组成日期——13 月、40 日这种直接被日历挡回去。
pub(crate) fn date_from(y: &str, m: &str, d: &str) -> Option<NaiveDate> {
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
pub(crate) fn find_hms(row: &str) -> Option<u32> {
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
pub(crate) fn find_clock(row: &str) -> Option<NaiveTime> {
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
