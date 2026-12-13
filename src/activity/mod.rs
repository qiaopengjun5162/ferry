//! 运动数据的摆渡层。
//!
//! 咕咚、数字心动、Keep 这些 App 都只能「从佳明读」，没有一家会把历史数据
//! 推给佳明。所以真正可行的路是：把各家的记录统一成一种标准文件，
//! 再由 Ferry 去重、转格式，最后送进 Garmin Connect 或手表。
//!
//! 这一层只做「文件 → 统一活动模型」，不碰网络、不碰设备，方便测试。

pub mod brief;
pub mod fit;
pub mod gpx;
pub mod ledger;
pub mod manual;
pub mod model;
pub mod tcx;
pub mod zip;

pub use ledger::{RunLedger, RunRecord};
pub use model::{Activity, ActivityKey, SourceKind, Sport, TrackPoint};

use anyhow::Result;
use std::path::{Path, PathBuf};

/// 一次导入里被跳过的文件，以及为什么跳过。
pub struct SkipNote {
    pub path: PathBuf,
    pub reason: String,
}

impl SkipNote {
    pub fn new(path: impl Into<PathBuf>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

/// 扫描结果：找到了哪些文件、哪些没处理、顺手解开了几个压缩包。
pub struct ScanOutcome {
    pub files: Vec<PathBuf>,
    pub notes: Vec<SkipNote>,
    pub zips: usize,
}

/// 递归找出所有活动文件。
///
/// 三种情况都照顾到：
/// - 目录：一层层往下翻；
/// - 压缩包：咕咚「备份与恢复 → 导出数据」给的就是 zip，直接在里面找 gpx/tcx/fit；
/// - 汇总表（csv）：佳明不收，但要明确告诉人「为什么不行」，而不是一句「不认识」。
pub fn scan_inputs(paths: &[PathBuf]) -> ScanOutcome {
    let mut found = Vec::new();
    let mut notes = Vec::new();
    let mut zips = 0;

    for p in paths {
        if p.is_file() {
            if kind_of(p).is_some() {
                found.push(p.clone());
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match ext.as_str() {
                "zip" => match unzip_into(p, &mut found, &mut notes) {
                    Ok(n) if n > 0 => zips += 1,
                    Ok(_) => notes.push(SkipNote::new(p, "压缩包打开了，但里面没有 gpx / tcx / fit")),
                    Err(e) => notes.push(SkipNote::new(p, format!("{e:#}"))),
                },
                "csv" | "xls" | "xlsx" => notes.push(SkipNote::new(
                    p,
                    "这是汇总表（只有里程和用时，没有轨迹点），佳明不收；要导活动得在 App 里导出 GPX / TCX",
                )),
                "json" => notes.push(SkipNote::new(
                    p,
                    "这是 App 的备份数据，不是轨迹文件；请在 App 里选「导出轨迹」",
                )),
                _ => notes.push(SkipNote::new(p, "不是 gpx / tcx / fit 文件")),
            }
        } else if p.is_dir() {
            walk(p, 0, &mut found, &mut notes, &mut zips);
        } else {
            notes.push(SkipNote::new(p, "路径不存在"));
        }
    }
    found.sort();
    found.dedup();
    ScanOutcome {
        files: found,
        notes,
        zips,
    }
}

/// 把 zip 解到临时目录（同名包只解一次），并把解出来的轨迹加进候选。
fn unzip_into(
    zip_path: &Path,
    found: &mut Vec<PathBuf>,
    notes: &mut Vec<SkipNote>,
) -> Result<usize> {
    let tag = format!(
        "{}-{}",
        zip_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "pack".into()),
        std::fs::metadata(zip_path).map(|m| m.len()).unwrap_or(0)
    );
    let dest = std::env::temp_dir()
        .join("ferry-unzip")
        .join(sanitize_dir(&tag));
    let (files, extra) = zip::extract_activities(zip_path, &dest)?;
    found.extend(files.iter().cloned());
    for msg in extra {
        notes.push(SkipNote::new(zip_path, msg));
    }
    Ok(files.len())
}

fn sanitize_dir(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect()
}

fn walk(
    dir: &Path,
    depth: usize,
    found: &mut Vec<PathBuf>,
    notes: &mut Vec<SkipNote>,
    zips: &mut usize,
) {
    if depth > 6 {
        notes.push(SkipNote::new(dir, "目录嵌套太深，跳过"));
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        notes.push(SkipNote::new(dir, "没有读取权限"));
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk(&path, depth + 1, found, notes, zips);
        } else if kind_of(&path).is_some() {
            found.push(path);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        {
            // 有人先解压出一层文件夹、再放一个包进去，这种也要能认
            match unzip_into(&path, found, notes) {
                Ok(n) if n > 0 => *zips += 1,
                Ok(_) => {}
                Err(e) => notes.push(SkipNote::new(&path, format!("{e:#}"))),
            }
        }
    }
}

pub fn kind_of(path: &Path) -> Option<SourceKind> {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(SourceKind::from_ext)
}

/// 读一批文件，坏文件只记一笔、不中断整批。
pub fn load(files: &[PathBuf]) -> (Vec<Activity>, Vec<SkipNote>) {
    let mut acts = Vec::new();
    let mut notes = Vec::new();
    for f in files {
        match parse_file(f) {
            Ok(mut v) if !v.is_empty() => acts.append(&mut v),
            Ok(_) => notes.push(SkipNote::new(f, "文件里没有运动记录")),
            Err(e) => notes.push(SkipNote::new(f, format!("{e:#}"))),
        }
    }
    (acts, notes)
}

pub fn parse_file(path: &Path) -> Result<Vec<Activity>> {
    match kind_of(path) {
        Some(SourceKind::Gpx) => Ok(vec![gpx::parse_path(path)?]),
        Some(SourceKind::Tcx) => tcx::parse_path(path),
        Some(SourceKind::Fit) => crate::activity::fit::parse_path(path),
        None => anyhow::bail!("不认识的文件类型"),
    }
}

/// 批内去重：同一次活动可能同时存在 GPX 和 TCX（甚至导出两遍），
/// 只留数据最全的那份，其余记下「和谁重复了」，让人看得见。
pub struct BatchDedup {
    pub kept: Vec<Activity>,
    pub dropped: Vec<(Activity, String)>,
}

pub fn dedup_batch(mut acts: Vec<Activity>) -> BatchDedup {
    // 先按开始时间排，相同活动的候选一定挨在一起
    acts.sort_by_key(|a| a.start);
    let mut kept: Vec<Activity> = Vec::new();
    let mut dropped = Vec::new();

    for act in acts {
        if let Some(pos) = kept.iter().position(|k| k.is_same_run(&act)) {
            if act.quality() > kept[pos].quality() {
                let old = std::mem::replace(&mut kept[pos], act);
                let msg = format!(
                    "和 {} 是同一次运动，已合并留数据更全的那份",
                    kept[pos].source.display()
                );
                dropped.push((old, msg));
            } else {
                let msg = format!(
                    "和 {} 是同一次运动，已合并留数据更全的那份",
                    kept[pos].source.display()
                );
                dropped.push((act, msg));
            }
        } else {
            kept.push(act);
        }
    }
    kept.sort_by_key(|a| a.start);
    BatchDedup { kept, dropped }
}

/// 给一批活动分配互不撞名的输出路径。两道防线都要有：
/// 先防本批次内撞名（同一分钟的两场），再防磁盘上已有同名文件——
/// 只查前者就敢写「绝不覆盖已有文件」，是句空话。
///
/// 候选名用有界迭代：真撞到一万份同名就报错停下，别在 while 里转死。
fn unique_paths(acts: &[Activity], out_dir: &Path, ext: &str) -> Result<Vec<PathBuf>> {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut paths = Vec::with_capacity(acts.len());
    for act in acts {
        let base = act.file_stem();
        let stem = (0..10_000)
            .map(|n| {
                if n == 0 {
                    base.clone()
                } else {
                    format!("{base}-{}", n + 1)
                }
            })
            .find(|s| !used.contains(s) && !out_dir.join(format!("{s}.{ext}")).exists())
            .ok_or_else(|| anyhow::anyhow!("同名文件太多，无法给「{base}」分配文件名"))?;
        used.insert(stem.clone());
        paths.push(out_dir.join(format!("{stem}.{ext}")));
    }
    Ok(paths)
}

/// 把活动写成 TCX 放进输出目录，同名时编号，绝不覆盖已有文件。
pub fn write_ready(acts: &[Activity], out_dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out_dir)?;
    let paths = unique_paths(acts, out_dir, "tcx")?;
    let mut written = Vec::with_capacity(paths.len());
    for (act, path) in acts.iter().zip(paths.iter()) {
        std::fs::write(path, tcx::write_tcx(act))?;
        written.push(path.clone());
    }
    Ok(written)
}

/// 去重之后的「待处理」集合，三种落地方式（整理包 / 手表 / Connect）共用。
pub struct Prepared {
    pub kept: Vec<Activity>,
    pub merged: Vec<(Activity, String)>,
    pub already: Vec<Activity>,
    pub skipped: Vec<SkipNote>,
    pub zips: usize,
}

pub fn prepare(
    paths: &[PathBuf],
    ledger: &RunLedger,
    channel: &str,
    force: bool,
) -> Result<Prepared> {
    let scan = scan_inputs(paths);
    let mut skipped = scan.notes;
    let (acts, parse_notes) = load(&scan.files);
    skipped.extend(parse_notes);

    let dedup = dedup_batch(acts);
    let mut kept = Vec::new();
    let mut already = Vec::new();
    for act in dedup.kept {
        if !force && ledger.seen_for(&act, channel).is_some() {
            already.push(act);
        } else {
            kept.push(act);
        }
    }

    Ok(Prepared {
        kept,
        merged: dedup.dropped,
        already,
        skipped,
        zips: scan.zips,
    })
}

/// 一次导入的完整结果，报告只认这个结构。
pub struct ImportOutcome {
    pub ready_dir: PathBuf,
    pub written: Vec<PathBuf>,
    pub kept: Vec<Activity>,
    pub merged: Vec<(Activity, String)>,
    pub already: Vec<Activity>,
    pub skipped: Vec<SkipNote>,
    pub zips: usize,
}

/// 把一批路径整理成「可以直接拖进 Connect 的 TCX 包」。
///
/// 三层去重：同一文件内重复、批内同一次运动（GPX+TCX）、账本里历史上导过的。
/// `channel` 决定账本怎么记；`ready` 这一层不拦重复，方便反复重跑。
pub fn import(
    paths: &[PathBuf],
    out_dir: &Path,
    ledger: &mut RunLedger,
    channel: &str,
    force: bool,
) -> Result<ImportOutcome> {
    let Prepared {
        kept,
        merged,
        already,
        skipped,
        zips,
    } = prepare(paths, ledger, channel, force)?;
    let written = if kept.is_empty() {
        Vec::new()
    } else {
        write_ready(&kept, out_dir)?
    };
    for (act, path) in kept.iter().zip(written.iter()) {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            ledger.record(act, channel, name)?;
        }
    }

    Ok(ImportOutcome {
        ready_dir: out_dir.to_path_buf(),
        written,
        kept,
        merged,
        already,
        skipped,
        zips,
    })
}

/// 把活动写成 FIT，供写手表用。文件名与 TCX 包保持一致，方便对照。
pub fn write_fit(acts: &[Activity], out_dir: &Path, serial: u32) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out_dir)?;
    let paths = unique_paths(acts, out_dir, "fit")?;
    let mut written = Vec::with_capacity(paths.len());
    for (act, path) in acts.iter().zip(paths.iter()) {
        std::fs::write(path, fit::encode(act, serial))?;
        written.push(path.clone());
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    fn act(start: &str, dur: u32, dist: f64, hr: bool, src: &str) -> Activity {
        let mut a = Activity::new(
            DateTime::parse_from_rfc3339(start)
                .unwrap()
                .with_timezone(&Utc),
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from(src),
        );
        a.summary.duration_secs = Some(dur);
        a.summary.distance_m = Some(dist);
        if hr {
            a.points.push(TrackPoint {
                heart_rate: Some(150),
                ..Default::default()
            });
        }
        a
    }

    #[test]
    fn dedup_keeps_the_richer_copy() {
        let gpx = act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "a.gpx");
        let tcx = act("2026-11-01T01:00:02Z", 1800, 5010.0, true, "a.tcx");
        let d = dedup_batch(vec![gpx, tcx]);
        assert_eq!(d.kept.len(), 1);
        assert_eq!(d.kept[0].source.to_string_lossy(), "a.tcx");
        assert_eq!(d.dropped.len(), 1);
    }

    #[test]
    fn dedup_keeps_distinct_runs() {
        let a = act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "a.gpx");
        let b = act("2026-11-03T01:00:00Z", 1800, 5000.0, false, "b.gpx");
        let d = dedup_batch(vec![a, b]);
        assert_eq!(d.kept.len(), 2);
        assert!(d.dropped.is_empty());
    }

    #[test]
    fn scan_finds_nested_files_and_skips_others() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("咕咚");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.gpx"), "<gpx/>").unwrap();
        std::fs::write(sub.join("b.txt"), "x").unwrap();
        let scan = scan_inputs(&[tmp.path().to_path_buf()]);
        assert_eq!(scan.files.len(), 1);
        assert!(scan.files[0].ends_with("a.gpx"));
        assert!(scan.notes.is_empty(), "txt 在目录里应当被静默忽略");
    }

    #[test]
    fn scan_unzips_codoon_style_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let gpx = b"<?xml version=\"1.0\"?><gpx version=\"1.1\"><trk><trkseg>\
<trkpt lat=\"39.9\" lon=\"116.4\"><time>2026-11-10T22:30:00Z</time></trkpt>\
</trkseg></trk></gpx>";
        let pack = zip::tests::build_zip(&[
            ("routes/run1.gpx", gpx.as_slice(), true),
            ("summary.csv", b"date,km\n2026-11-10,5\n".as_slice(), false),
        ]);
        std::fs::write(tmp.path().join("咕咚导出.zip"), &pack).unwrap();

        let scan = scan_inputs(&[tmp.path().to_path_buf()]);
        assert_eq!(scan.zips, 1, "应认出并解开一个压缩包");
        assert_eq!(scan.files.len(), 1, "只应取包里的 gpx，csv 不收");
        assert!(
            scan.files[0]
                .extension()
                .unwrap()
                .eq_ignore_ascii_case("gpx")
        );
    }

    #[test]
    fn csv_gets_a_readable_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let csv = tmp.path().join("運動記錄.csv");
        std::fs::write(&csv, "date,km\n").unwrap();
        let scan = scan_inputs(&[csv]);
        assert!(scan.files.is_empty());
        assert_eq!(scan.notes.len(), 1);
        assert!(
            scan.notes[0].reason.contains("汇总表"),
            "要讲清楚为什么不行：{}",
            scan.notes[0].reason
        );
    }

    /// 一个点就够真解析了。zip 的「有轨迹 / 没轨迹」两只样本共用它，
    /// 保证差别只在包里有没有 gpx，不在 gpx 本身写得对不对。
    const ONE_POINT_GPX: &[u8] = b"<?xml version=\"1.0\"?><gpx version=\"1.1\"><trk><trkseg>\
<trkpt lat=\"39.9\" lon=\"116.4\"><time>2026-11-10T22:30:00Z</time></trkpt>\
</trkseg></trk></gpx>";

    fn pack(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        zip::tests::build_zip(entries)
    }

    // ------------------------------------------------ 顶层 zip：有货 / 没货

    #[test]
    fn top_level_zip_with_track_counts_as_one() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("one.zip");
        std::fs::write(&p, pack(&[("routes/run1.gpx", ONE_POINT_GPX, true)])).unwrap();

        let scan = scan_inputs(&[p]);
        assert_eq!(scan.zips, 1, "解出轨迹的包要算一个");
        assert_eq!(scan.files.len(), 1);
        assert!(
            scan.notes.is_empty(),
            "有货的包不该报空：{:?}",
            scan.notes.iter().map(|n| &n.reason).collect::<Vec<_>>()
        );
    }

    #[test]
    fn top_level_zip_without_track_says_empty_and_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("empty.zip");
        std::fs::write(&p, pack(&[("summary.csv", b"date,km\n", false)])).unwrap();

        let scan = scan_inputs(&[p]);
        assert_eq!(scan.zips, 0, "空包不算解开一个包");
        assert!(scan.files.is_empty(), "csv 不能当轨迹送进去");
        assert!(
            scan.notes
                .iter()
                .any(|n| n.reason.contains("没有 gpx / tcx / fit")),
            "要当面说清包里没货：{:?}",
            scan.notes.iter().map(|n| &n.reason).collect::<Vec<_>>()
        );
    }

    #[test]
    fn json_backup_gets_a_readable_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("backup.json");
        std::fs::write(&p, "{}").unwrap();

        let scan = scan_inputs(&[p]);
        assert!(scan.files.is_empty());
        assert_eq!(scan.notes.len(), 1);
        assert!(
            scan.notes[0].reason.contains("备份数据"),
            "logs 不是轨迹，要说清去哪导出：{}",
            scan.notes[0].reason
        );
    }

    // ------------------------------------------------------ 临时目录名清洗

    #[test]
    fn sanitize_dir_keeps_safe_chars_and_caps_length() {
        assert_eq!(sanitize_dir("a-b_c"), "a-b_c", "连字符和下划线是安全的");
        let got = sanitize_dir("咕咚/导出:2026?.zip");
        for bad in ['/', ':', '?'] {
            assert!(!got.contains(bad), "'{bad}' 必须被换掉：{got}");
        }
        assert_eq!(sanitize_dir(&"a".repeat(200)).len(), 80, "目录名要封顶");
    }

    // ---------------------------------------------------------- 递归与深度

    #[test]
    fn walk_stops_after_seven_levels_and_tells_why() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dir = tmp.path().to_path_buf();
        let mut sixth = PathBuf::new();
        for i in 0..8 {
            dir = dir.join(format!("d{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            if i == 5 {
                sixth = dir.join("six.gpx");
            }
        }
        std::fs::write(&sixth, ONE_POINT_GPX).unwrap();
        std::fs::write(dir.join("deep.gpx"), ONE_POINT_GPX).unwrap();

        let scan = scan_inputs(&[tmp.path().to_path_buf()]);
        assert_eq!(scan.files.len(), 1, "第 6 层要收，第 7 层起不收");
        assert!(scan.files[0].ends_with("six.gpx"));
        assert!(
            scan.notes.iter().any(|n| n.reason.contains("嵌套太深")),
            "跳过深层要留一句，别静默：{:?}",
            scan.notes.iter().map(|n| &n.reason).collect::<Vec<_>>()
        );
    }

    #[test]
    fn deep_empty_zip_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("empty.zip"),
            pack(&[("summary.csv", b"date,km\n", false)]),
        )
        .unwrap();

        let scan = scan_inputs(&[tmp.path().to_path_buf()]);
        assert_eq!(scan.zips, 0, "深层空包也不该算成一个");
    }

    // -------------------------------------------------------------- 读取批

    #[test]
    fn empty_tcx_is_noted_not_loaded() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("empty.tcx");
        std::fs::write(&p, "<?xml version=\"1.0\"?><TrainingCenterDatabase/>").unwrap();

        let (acts, notes) = load(&[p]);
        assert!(acts.is_empty());
        assert_eq!(notes.len(), 1, "读不出的文件要单独记一笔");
        assert!(
            notes[0].reason.contains("没有可用的运动记录"),
            "要说清没读出什么：{}",
            notes[0].reason
        );
    }

    // -------------------------------------------------------------- 批内去重

    #[test]
    fn dedup_of_equal_quality_keeps_the_first_seen() {
        let a = act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "a.gpx");
        let b = act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "b.gpx");

        let d = dedup_batch(vec![a, b]);
        assert_eq!(d.kept.len(), 1);
        assert_eq!(d.kept[0].source.to_string_lossy(), "a.gpx");
        assert_eq!(d.dropped.len(), 1);
        assert_eq!(d.dropped[0].0.source.to_string_lossy(), "b.gpx");
    }

    // ------------------------------------------------------- 写出：两份共用

    #[test]
    fn write_ready_numbers_same_stem_without_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        let acts: Vec<_> = (0..3)
            .map(|_| act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "same.gpx"))
            .collect();

        let paths = write_ready(&acts, tmp.path()).unwrap();
        let names: Vec<_> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names.len(), 3);
        assert!(names[0].ends_with(".tcx"), "{names:?}");
        assert!(names[1].ends_with("-2.tcx"), "第二份要编号：{names:?}");
        assert!(names[2].ends_with("-3.tcx"), "第三份要递增：{names:?}");
    }

    #[test]
    fn write_ready_does_not_overwrite_a_file_already_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let a = act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "run.gpx");
        let first = write_ready(std::slice::from_ref(&a), tmp.path()).unwrap();
        std::fs::write(&first[0], "用户手工改过的内容").unwrap();

        let second = write_ready(&[a], tmp.path()).unwrap();
        assert_ne!(second[0], first[0], "重跑要换名字，不能盖掉旧文件");
        assert_eq!(
            std::fs::read_to_string(&first[0]).unwrap(),
            "用户手工改过的内容",
            "旧文件要原样留着"
        );
    }

    #[test]
    fn write_fit_writes_named_files_with_content() {
        let tmp = tempfile::tempdir().unwrap();
        let acts: Vec<_> = (0..3)
            .map(|_| act("2026-11-01T01:00:00Z", 1800, 5000.0, false, "same.gpx"))
            .collect();

        let paths = write_fit(&acts, tmp.path(), 42).unwrap();
        let names: Vec<_> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names.len(), 3);
        assert!(names[0].ends_with(".fit"), "{names:?}");
        assert!(names[1].ends_with("-2.fit"), "第二份要编号：{names:?}");
        assert!(names[2].ends_with("-3.fit"), "第三份要递增：{names:?}");
        for p in &paths {
            assert!(
                std::fs::metadata(p).unwrap().len() > 20,
                "写出的是空文件：{}",
                p.display()
            );
        }
    }

    // -------------------------------------------------------------- 强制重传

    #[test]
    fn prepare_skips_seen_unless_force() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("run.gpx");
        std::fs::write(&p, ONE_POINT_GPX).unwrap();
        let parsed = parse_file(&p).unwrap();
        let mut ledger = RunLedger::load(tmp.path().join("runs.jsonl"));
        ledger.record(&parsed[0], "ready", "run.gpx").unwrap();

        let normal = prepare(std::slice::from_ref(&p), &ledger, "ready", false).unwrap();
        assert_eq!(normal.kept.len(), 0, "导过的默认跳过");
        assert_eq!(normal.already.len(), 1);

        let forced = prepare(&[p], &ledger, "ready", true).unwrap();
        assert_eq!(forced.kept.len(), 1, "--force 要真重新做");
        assert_eq!(forced.already.len(), 0);
    }
}
