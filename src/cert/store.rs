//! 累积的成绩单记录：`~/.ferry/runs/races.json`。
//!
//! 重复识别同一场是覆盖，不是追加；「已写入 Connect」这类状态重新识别时不能被抹掉，
//! 否则再跑一遍 `--upload` 会往账号里塞第二条一样的活动。

use super::Certificate;
use anyhow::Result;
use chrono::NaiveDate;
use std::path::{Path, PathBuf};

/// 累积的成绩单记录存在这儿，重复识别同一场会覆盖而不是堆两条。
pub fn store_path(home: &Path) -> PathBuf {
    home.join("runs").join("races.json")
}

/// 「同一天、距离差不到 500 米」算同一场。
///
/// 500 米是这个判据的全部含义：证书上的距离和表上量出来的差个几百米很正常，
/// 再放宽就会把同一天的 10 公里和半马并成一场。
///
/// 识别、覆盖、记账三处都用这一条，所以只写一遍——分开写的时候，
/// `mark_uploaded` 那份漏了边界测试（`<` 改成 `<=` 抓不住）。
pub(crate) fn same_race(
    date: NaiveDate,
    distance_m: f64,
    other_date: NaiveDate,
    other_distance_m: f64,
) -> bool {
    date == other_date && (distance_m - other_distance_m).abs() < 500.0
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
        if same_race(c.date, c.distance_m, date, distance_m) {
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

pub(crate) fn save_store(home: &Path, all: &[Certificate]) -> Result<()> {
    let path = store_path(home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(all)?)?;
    Ok(())
}
