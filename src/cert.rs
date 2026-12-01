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
use anyhow::{Context, Result};
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};

/// 一行识别结果。坐标是 0~1 的相对值，原点在左下角。
#[derive(Debug)]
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
    ///
    /// 判据只有一份，在 `store::same_race`：识别完覆盖用的和记账用的必须是同一条，
    /// 否则会出现「识别时算两条、记账时算一条」这种只有用户看得见的错。
    pub fn is_same_race(&self, other: &Certificate) -> bool {
        store::same_race(self.date, self.distance_m, other.date, other.distance_m)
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

mod fields;
mod ocr;
mod render;
mod store;

pub(crate) use fields::*;
pub use ocr::*;
pub use render::*;
pub use store::*;

#[cfg(test)]
mod tests;
