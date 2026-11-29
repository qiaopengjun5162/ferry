//! 运动数据的账本：记住「哪一次运动已经导过了」。
//!
//! 和媒体账本分开存（`~/.ferry/runs.jsonl`），因为判断口径完全不同：
//! 音乐认内容哈希，运动认「开始时间 + 时长 + 距离」。
//!
//! 追加写、只增不改。坏行跳过并计数，不因为一行坏了就丢掉整本账。

use super::model::{Activity, same_run};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunRecord {
    /// 开始时间（Unix 秒，UTC）
    pub start: i64,
    /// 时长（秒）
    pub duration: u32,
    /// 距离（米）
    pub distance: u32,
    /// 送去哪儿：ready / watch / connect
    pub channel: String,
    /// 落地的文件名
    pub name: String,
    /// 记这笔的时间（Unix 秒）
    pub at: i64,
}

pub struct RunLedger {
    path: PathBuf,
    records: Vec<RunRecord>,
    bad_lines: usize,
}

impl RunLedger {
    pub fn default_path(home: &Path) -> PathBuf {
        home.join("runs.jsonl")
    }

    pub fn load(path: PathBuf) -> Self {
        let mut records = Vec::new();
        let mut bad_lines = 0;
        if let Ok(f) = std::fs::File::open(&path) {
            for line in BufReader::new(f).lines() {
                let Ok(line) = line else { continue };
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                match serde_json::from_str::<RunRecord>(t) {
                    Ok(r) => records.push(r),
                    Err(_) => bad_lines += 1,
                }
            }
        }
        Self {
            path,
            records,
            bad_lines,
        }
    }

    pub fn records(&self) -> &[RunRecord] {
        &self.records
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn bad_lines(&self) -> usize {
        self.bad_lines
    }

    /// 这次运动是不是已经导过（或导过的一部分）。
    pub fn seen(&self, act: &Activity) -> Option<&RunRecord> {
        self.records.iter().find(|r| {
            same_run(
                r.start,
                r.duration,
                f64::from(r.distance),
                act.start.timestamp(),
                act.duration_secs(),
                act.distance_m(),
            )
        })
    }

    /// 这次运动是不是已经通过某个渠道导过了。
    /// 分渠道是因为「进了整理包」不等于「进了手表」，
    /// 用 ready 记录去拦 watch 会让人以为写表成功。
    pub fn seen_for(&self, act: &Activity, channel: &str) -> Option<&RunRecord> {
        self.records.iter().find(|r| {
            r.channel == channel
                && same_run(
                    r.start,
                    r.duration,
                    f64::from(r.distance),
                    act.start.timestamp(),
                    act.duration_secs(),
                    act.distance_m(),
                )
        })
    }

    pub fn record(&mut self, act: &Activity, channel: &str, name: &str) -> Result<()> {
        // 同一次运动、同一个通道，再记一遍没有意义。
        //
        // `ready` 这一层故意不拦重复（方便反复导出重跑），但账本记的是
        // 「哪些运动导过」，不是「点过几次导出」。不加这道闸，跑三次就多三行，
        // `status` 里同一条运动显示三遍，看着像导了三次不同的运动。
        // 2026-11-18 的账本里就真躺着这样三条一模一样的记录。
        //
        // 判据与 `seen_for` 一致（同一次运动 + 同一通道），文件名不参与：
        // 重跑时输出目录里已有同名文件，新文件会带上 `-2` 后缀，若把文件名
        // 也算进身份，同一次运动照样会被记成第二行。
        if self.seen_for(act, channel).is_some() {
            return Ok(());
        }

        let rec = RunRecord {
            start: act.start.timestamp(),
            duration: act.duration_secs(),
            distance: act.distance_m().round() as u32,
            channel: channel.to_string(),
            name: name.to_string(),
            at: chrono::Utc::now().timestamp(),
        };
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("账本写不了: {}", self.path.display()))?;
        writeln!(f, "{}", serde_json::to_string(&rec)?)?;
        self.records.push(rec);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::model::{SourceKind, Sport};
    use chrono::{DateTime, Utc};

    fn act(start: &str, dur: u32, dist: f64) -> Activity {
        let mut a = Activity::new(
            DateTime::parse_from_rfc3339(start)
                .unwrap()
                .with_timezone(&Utc),
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from("x.gpx"),
        );
        a.summary.duration_secs = Some(dur);
        a.summary.distance_m = Some(dist);
        a
    }

    #[test]
    fn records_and_recognises_the_same_run() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("runs.jsonl");
        let mut led = RunLedger::load(path.clone());
        let a = act("2026-11-01T01:00:00Z", 1800, 5000.0);
        assert!(led.seen(&a).is_none());
        led.record(&a, "ready", "a.tcx").unwrap();

        let again = RunLedger::load(path);
        let b = act("2026-11-01T01:00:05Z", 1802, 5030.0);
        assert!(again.seen(&b).is_some(), "差几秒、几十米仍应认作同一次");
        let c = act("2026-11-05T01:00:00Z", 1800, 5000.0);
        assert!(again.seen(&c).is_none());
    }

    #[test]
    fn bad_lines_are_counted_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("runs.jsonl");
        std::fs::write(&path, "not json\n{\"start\":1}\n").unwrap();
        let led = RunLedger::load(path);
        assert_eq!(led.bad_lines(), 2);
        assert_eq!(led.len(), 0);
    }

    #[test]
    fn 同一次运动反复导出只记一行() {
        // `ready` 层不拦重复，重跑是常态。账本要是跟着一起长，
        // `status` 里同一条运动会显示成三遍，看着像导了三次不同的运动。
        let tmp = tempfile::tempdir().unwrap();
        let mut led = RunLedger::load(tmp.path().join("runs.jsonl"));
        let a = act("2026-11-15T22:30:00Z", 900, 2220.0);

        led.record(&a, "ready", "a.tcx").unwrap();
        led.record(&a, "ready", "a.tcx").unwrap();
        led.record(&a, "ready", "a-2.tcx").unwrap();

        assert_eq!(led.len(), 1, "同一次运动只该有一行，不管文件名换没换");
        assert_eq!(
            led.records().len(),
            1,
            "status 是照 records() 打的，别只改 len()"
        );
    }

    #[test]
    fn 不同通道各记一行() {
        // 导成 TCX（给 Connect）和写进手表是两件事，各自要留痕。
        let tmp = tempfile::tempdir().unwrap();
        let mut led = RunLedger::load(tmp.path().join("runs.jsonl"));
        let a = act("2026-11-15T22:30:00Z", 900, 2220.0);

        led.record(&a, "ready", "a.tcx").unwrap();
        led.record(&a, "watch", "a.fit").unwrap();

        assert_eq!(led.len(), 2);
        assert!(led.seen_for(&a, "ready").is_some());
        assert!(led.seen_for(&a, "watch").is_some());
    }
}
