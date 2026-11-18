//! 成绩单识别：图片 → 一场比赛的结构化记录。
//!
//! 解决的是「我没有会员、导不出轨迹，但我想让佳明里有这几场马拉松」这件事。
//! 成绩单上一共就四样有用的东西：赛事、日期、距离、净成绩。识别出来之后
//! 既能生成手动录入清单，也能（登录后）直接写进 Garmin Connect。
//!
//! 识别用 macOS 自带的 Vision 框架，**不上传图片、不需要 API Key**。
//! 第一次用会现场编译一个几十行的小程序（几秒钟），之后复用。

use crate::activity::manual::{self, ManualRun};
use crate::activity::model::Sport;
use anyhow::{bail, Context, Result};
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
}

impl Certificate {
    pub fn km(&self) -> f64 {
        self.distance_m / 1000.0
    }

    pub fn summary(&self) -> String {
        let t = self
            .start_time
            .map(|t| t.format("%H:%M").to_string())
            .unwrap_or_else(|| "--:--".into());
        format!(
            "{}  {} {}  {:.2} km  {}",
            self.date.format("%Y-%m-%d"),
            t,
            self.race,
            self.km(),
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
pub fn extract(rows: &[String], source: &str) -> Result<Certificate> {
    let date = rows
        .iter()
        .find_map(|r| find_date(r))
        .context("没认出比赛日期。成绩单上要有「2026年9月20日」或「2026-09-20」这样的日期")?;

    let duration_secs = pick_duration(rows)
        .context("没认出成绩。成绩单上要有「净计时成绩 3:52:10」或「枪声成绩 3:55:41」")?;

    let distance_m = pick_distance(rows).context(
        "没认出距离。成绩单上要有「42.195 公里」，或者至少写明「全程马拉松 / 半程马拉松」",
    )?;

    let start_time = rows
        .iter()
        .find(|r| contains_any(r, &["起跑", "发枪", "开始时间"]))
        .and_then(|r| find_clock(r));

    let race = pick_race(rows).unwrap_or_else(|| "马拉松".to_string());
    let bib = rows
        .iter()
        .find(|r| contains_any(r, &["参赛号", "号码布", "bib"]))
        .and_then(|r| value_after(r, &["参赛号", "号码布", "bib"]))
        .filter(|v| !v.is_empty());
    let name = rows
        .iter()
        .find(|r| contains_any(r, &["姓名", "选手"]))
        .and_then(|r| value_after(r, &["选手姓名", "姓名", "选手"]))
        .filter(|v| !v.is_empty());

    Ok(Certificate {
        race,
        date,
        start_time,
        distance_m,
        duration_secs,
        bib,
        name,
        source: source.to_string(),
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
    // 1. 明确写了「42.195 公里」
    for row in rows {
        if contains_any(row, &["公里", "km", "千米"]) {
            if let Some(v) = manual::parse_distance_m(row) {
                if (1000.0..=200_000.0).contains(&v) {
                    return Some(v);
                }
            }
        }
    }
    // 2. 只写了项目名
    for row in rows {
        let l = row.to_lowercase();
        if l.contains("全程") || l.contains("全马") || l.contains("full marathon") {
            return Some(42_195.0);
        }
        if l.contains("半程") || l.contains("半马") || l.contains("half marathon") {
            return Some(21_097.5);
        }
    }
    None
}

fn pick_race(rows: &[String]) -> Option<String> {
    // 标题行：含「马拉松」且不是「全程马拉松 42.195 公里」这种纯项目行
    let mut best: Option<&String> = None;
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
            || row.contains("公里")
            || row.to_lowercase().contains("km");
        if is_project_only {
            continue;
        }
        match best {
            Some(b) if b.chars().count() >= row.chars().count() => {}
            _ => best = Some(row),
        }
    }
    best.map(|r| {
        r.replace(['•', '·', '|', '　'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_string()
    })
    .filter(|s| !s.is_empty())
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
        let parts: Vec<&str> = token.split('-').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 3 {
            let (y, m, d) = (parts[0], parts[1], parts[2]);
            if y.len() == 4 {
                if let (Ok(y), Ok(m), Ok(d)) =
                    (y.parse::<i32>(), m.parse::<u32>(), d.parse::<u32>())
                {
                    if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
                        return Some(date);
                    }
                }
            }
        }
    }
    None
}

/// 找 h:mm:ss 形式的成绩。
fn find_hms(row: &str) -> Option<u32> {
    for token in row.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_ascii_digit() && c != ':');
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() == 3 && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty()) {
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
        if parts.len() == 2 && parts.iter().all(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit())) {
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

    let output = match Command::new("swiftc").args(["-O", "-o"]).arg(&bin).arg(&src).output() {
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
pub fn upsert(home: &Path, cert: &Certificate) -> Result<()> {
    let mut all = load_store(home);
    let same = |a: &Certificate| {
        a.date == cert.date && (a.distance_m - cert.distance_m).abs() < 500.0
    };
    all.retain(|c| !same(c));
    all.push(cert.clone());
    all.sort_by_key(|c| c.date);

    let path = store_path(home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(&all)?)?;
    Ok(())
}

/// 把所有成绩单渲染成一张可打印的清单。
pub fn render_checklist(certs: &[Certificate]) -> String {
    let runs: Vec<ManualRun> = certs.iter().map(|c| c.to_manual_run()).collect();
    let mut text = manual::render_with_title(&runs, "比赛成绩 · 手动录入清单");
    // 补上参赛号这类手填时用不到、但对账有用的信息
    text.push_str("\n## 原始识别结果（对账用）\n\n");
    for c in certs {
        let bib = c.bib.as_deref().unwrap_or("-");
        text.push_str(&format!(
            "- {} {}｜参赛号 {}｜来源 {}\n",
            c.date.format("%Y-%m-%d"),
            c.race,
            bib,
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
            Line { y: 0.258, x: 0.302, text: "3:52:10".into() },
            Line { y: 0.255, x: 0.102, text: "净计时成绩".into() },
            Line { y: 0.822, x: 0.417, text: "完赛证书".into() },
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
        let c = extract(&r, "cert.png").unwrap();
        assert_eq!(c.date, NaiveDate::from_ymd_opt(2026, 9, 20).unwrap());
        assert_eq!(c.duration_secs, 3 * 3600 + 52 * 60 + 10, "要取净成绩，不是枪声成绩");
        assert!((c.km() - 42.195).abs() < 0.01);
        assert_eq!(c.start_time, NaiveTime::from_hms_opt(7, 30, 0));
        assert_eq!(c.bib.as_deref(), Some("A10382"));
        assert!(c.race.contains("兰州马拉松"), "赛事名：{}", c.race);
    }

    #[test]
    fn 只有半马项目名也能定距离() {
        let r = rows(
            "2026西安马拉松
半程马拉松
净成绩 1:42:05
2026年10月25日",
        );
        let c = extract(&r, "x.png").unwrap();
        assert!((c.km() - 21.0975).abs() < 0.01);
        assert_eq!(c.duration_secs, 6125);
    }

    #[test]
    fn 缺日期时明确说缺什么() {
        let r = rows("完赛证书\n净计时成绩 3:52:10\n42.195公里");
        let err = extract(&r, "x.png").unwrap_err();
        assert!(format!("{err:#}").contains("日期"), "要说清缺什么：{err:#}");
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
        };
        upsert(home.path(), &c).unwrap();
        c.duration_secs = 13900;
        upsert(home.path(), &c).unwrap();
        let all = load_store(home.path());
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].duration_secs, 13900);
    }
}
