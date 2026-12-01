//! 通用小工具

use crate::model::{UploadReport, VerifyReport};
use std::fmt::Write as _;

/// 成绩单上没印起跑时刻时，按早上 8 点算。
///
/// 全项目只写这一处。之前填表指引写的是 07:30、真正上传用的是 08:00，
/// 同一个人同一场比赛，屏幕上和账号里能对不上——这种不一致用户查不出来，
/// 只会觉得「怎么跟我填的不一样」。
///
/// `from_hms_opt(8, 0, 0)` 永远返回 Some；用 `unwrap_or` 而不是 `unwrap`，
/// 是为了不在「生产代码禁 unwrap」这条硬规矩上开第一个口子。
pub fn default_start_time() -> chrono::NaiveTime {
    chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap_or(chrono::NaiveTime::MIN)
}

/// 把路径显示得短一点：压缩包里解出来的文件，显示成「包名 › 文件名」，
/// 而不是一串 /var/folders/... 的临时目录。
pub fn pretty_path(p: &std::path::Path) -> String {
    let s = p.display().to_string();
    if let Some(pos) = s.find("ferry-unzip/") {
        let rest = &s[pos + "ferry-unzip/".len()..];
        if let Some((pack, file)) = rest.split_once('/') {
            // 目录名是「包名-字节数」，显示时把大小尾巴去掉
            let pack = match pack.rsplit_once('-') {
                Some((head, tail))
                    if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) =>
                {
                    head
                }
                _ => pack,
            };
            return format!("{pack} › {file}");
        }
    }
    s
}

pub fn human(bytes: u64) -> String {
    bytefmt::format(bytes)
}

pub fn trunc(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        s.to_string()
    } else {
        let mut out: String = chars[..max].iter().collect();
        out.push('…');
        out
    }
}

pub fn avg_song_size(sizes: impl Iterator<Item = u64>) -> u64 {
    let mut sum = 0u64;
    let mut n = 0u64;
    for s in sizes {
        sum += s;
        n += 1;
    }
    sum.checked_div(n).unwrap_or(8 * 1024 * 1024)
}

/// 「整理运动数据」的结果。返回文本而不是直接打印：报告是用户唯一能看到的
/// 东西，写错了没人会去翻日志，所以它得能被断言。
pub fn import_report(o: &crate::activity::ImportOutcome) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "\n整理完成：可用 {} 次运动，输出 {} 个 TCX",
        o.kept.len(),
        o.written.len()
    );
    if o.zips > 0 {
        let _ = writeln!(s, "（已自动解开 {} 个压缩包，不用你手动解压）", o.zips);
    }
    for a in o.kept.iter().take(20) {
        let _ = writeln!(s, "  ① {}  ← {}", a.brief(), pretty_path(&a.source));
    }
    if o.kept.len() > 20 {
        let _ = writeln!(s, "  …… 还有 {} 次", o.kept.len() - 20);
    }
    if !o.merged.is_empty() {
        let _ = writeln!(
            s,
            "\n合并掉的重复（同一次运动的多份文件）：{} 份",
            o.merged.len()
        );
        for (a, why) in o.merged.iter().take(5) {
            let _ = writeln!(s, "  - {}  {}", a.brief(), why);
        }
    }
    if !o.already.is_empty() {
        let _ = writeln!(s, "\n之前已经导过、这次跳过：{} 次", o.already.len());
    }
    if !o.skipped.is_empty() {
        let _ = writeln!(s, "\n没处理的文件：{} 个", o.skipped.len());
        for item in o.skipped.iter().take(8) {
            let _ = writeln!(s, "  - {}  {}", item.path.display(), item.reason);
        }
        if o.skipped.len() > 8 {
            let _ = writeln!(s, "  …… 还有 {} 个", o.skipped.len() - 8);
        }
    }
    if !o.written.is_empty() {
        let _ = writeln!(s, "\n文件已经准备好了：{}", o.ready_dir.display());
        let _ = writeln!(s, "两条路，挑一条：");
        let _ = writeln!(
            s,
            "  · 没有数据线：打开 https://connect.garmin.cn ，点右上角的云朵图标 → 导入数据，把这些文件拖进去"
        );
        let _ = writeln!(
            s,
            "  · 有数据线：插上手表（手表上选「文件传输」），把刚才那句话再跑一遍，我直接写进去"
        );
    }
    s
}

/// 「写进手表」的结果，纯文本版本。
pub fn push_report(rep: &crate::activity::model::ActivityPushReport, total: usize) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "\n写入手表：成功 {} 个 / 共 {} 个，失败 {} 个（目录 {}）",
        rep.ok,
        if total > 0 { total } else { rep.ok + rep.fail },
        rep.fail,
        rep.folder
    );
    for (name, err) in &rep.failed {
        let _ = writeln!(s, "  失败  {name} —— {err}");
    }
    for note in &rep.notes {
        let _ = writeln!(s, "  提示  {note}");
    }
    s
}

/// 一次传输结果的文本。CLI 和 TUI 退出后都调用它，避免两处打印逻辑各写一遍、日后改漏。
///
/// `total` 为本次计划要传的首数，为 0 时不显示「共 N 首」。
pub fn transfer_report(rep: &UploadReport, total: usize) -> String {
    let mut s = String::new();
    let suffix = if total > 0 {
        format!("（共 {total} 首）")
    } else {
        String::new()
    };
    let _ = writeln!(
        s,
        "完成{}：读回校验一致 {} 首，没验上 {} 首，失败 {} 首，未出现 {} 首，内容不符 {} 首{suffix}",
        if total > 0 { "" } else { "本次传输" },
        rep.hash_verified(),
        rep.unverified.len(),
        rep.fail,
        rep.missing.len(),
        rep.mismatch.len()
    );
    for (name, err) in &rep.failed {
        let _ = writeln!(s, "  失败    {name} —— {err}");
    }
    for name in &rep.missing {
        let _ = writeln!(s, "  未出现  {name}（手表静默丢弃，下次会用新名字重传）");
    }
    for (name, err) in &rep.mismatch {
        let _ = writeln!(s, "  内容不符 {name} —— {err}（下次会用新名字重传）");
    }
    for (name, err) in rep.unverified.iter().take(5) {
        let _ = writeln!(
            s,
            "  没验上  {name} —— {err}（不能当成送进去了，拔线重插再看一眼）"
        );
    }
    if rep.unverified.len() > 5 {
        let _ = writeln!(s, "  没验上  还有 {} 首同类情况", rep.unverified.len() - 5);
    }
    for note in &rep.notes {
        let _ = writeln!(s, "  提示    {note}");
    }
    s
}

/// 主动巡检（ferry verify）的结果，纯文本版本。
pub fn verify_report(rep: &VerifyReport) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "\n巡检完成：应查 {} 首，内容完好 {} 首，丢失 {} 首，内容不符 {} 首，无法读回 {} 首",
        rep.expected,
        rep.ok,
        rep.missing.len(),
        rep.corrupt.len(),
        rep.unreadable.len()
    );
    if rep.is_clean() {
        let _ = writeln!(
            s,
            "✓ 全部正常：传过的歌都还在手表上，内容也和传上去时一致。"
        );
    }
    for name in &rep.missing {
        let _ = writeln!(
            s,
            "  丢失    {name}（账本记着传过，但手表上找不到——可能被删或换了表，重传会换新名字）"
        );
    }
    for (name, detail) in &rep.corrupt {
        let _ = writeln!(s, "  内容不符 {name} —— {detail}（建议用 --force 重传）");
    }
    for (name, reason) in &rep.unreadable {
        let _ = writeln!(
            s,
            "  无法读回 {name} —— {reason}（只确认了文件在，没能校验内容；某些固件会这样）"
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::model::{Activity, SourceKind, Sport};
    use crate::activity::{ImportOutcome, SkipNote};
    use crate::model::{UploadReport, VerifiedUpload, VerifyReport};
    use chrono::{DateTime, Utc};
    use std::path::PathBuf;

    fn run(source: &str) -> Activity {
        let start: DateTime<Utc> = DateTime::parse_from_rfc3339("2026-11-01T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        Activity::new(
            start,
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from(source),
        )
    }

    fn outcome() -> ImportOutcome {
        ImportOutcome {
            ready_dir: PathBuf::from("/tmp/ready"),
            written: Vec::new(),
            kept: Vec::new(),
            merged: Vec::new(),
            already: Vec::new(),
            skipped: Vec::new(),
            zips: 0,
        }
    }

    fn count(hay: &str, needle: &str) -> usize {
        hay.matches(needle).count()
    }

    #[test]
    fn 默认起跑时刻是早上八点() {
        assert_eq!(
            default_start_time(),
            chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap()
        );
    }

    #[test]
    fn 压缩包里的文件显示成包名加文件名() {
        assert_eq!(
            pretty_path(std::path::Path::new(
                "/var/folders/x/ferry-unzip/codoon-12345/2024/a.gpx"
            )),
            "codoon › 2024/a.gpx"
        );
        // 目录名里没有「-数字」尾巴时原样保留
        assert_eq!(
            pretty_path(std::path::Path::new(
                "/var/folders/x/ferry-unzip/咕咚包/track.gpx"
            )),
            "咕咚包 › track.gpx"
        );
        // 尾巴是数字（我们加的大小）就剥掉
        assert_eq!(
            pretty_path(std::path::Path::new("/x/ferry-unzip/my-pack-2/xx.gpx")),
            "my-pack › xx.gpx"
        );
        // 尾巴里有非数字：不是我们加的，不剥
        assert_eq!(
            pretty_path(std::path::Path::new("/x/ferry-unzip/my-pack-abc/xx.gpx")),
            "my-pack-abc › xx.gpx"
        );
        // 普通路径原样返回
        assert_eq!(
            pretty_path(std::path::Path::new("/Users/me/a.gpx")),
            "/Users/me/a.gpx"
        );
        // 切成两段才认，压缩包根目录下的文件不硬凑
        assert_eq!(
            pretty_path(std::path::Path::new("/tmp/ferry-unzip/only.gpx")),
            "/tmp/ferry-unzip/only.gpx"
        );
    }

    #[test]
    fn 截断按字符算不会把汉字切开() {
        assert_eq!(trunc("一二三四五", 3), "一二三…");
        assert_eq!(trunc("一二三", 3), "一二三", "正好等于上限不截");
        assert_eq!(trunc("abc", 5), "abc");
        assert_eq!(trunc("", 0), "");
    }

    #[test]
    fn 平均大小算不出来时给默认值() {
        assert_eq!(
            avg_song_size([].into_iter()),
            8 * 1024 * 1024,
            "没有歌时别除以 0"
        );
        assert_eq!(avg_song_size([100, 200].into_iter()), 150);
        assert_eq!(avg_song_size([7].into_iter()), 7);
    }

    #[test]
    fn 整理结果没有内容时不多打空段落() {
        let s = import_report(&outcome());
        assert!(s.contains("整理完成：可用 0 次运动，输出 0 个 TCX"), "{s}");
        assert!(!s.contains("自动解开"), "0 个包不该提压缩包: {s}");
        assert!(!s.contains("合并掉的重复"), "{s}");
        assert!(!s.contains("之前已经导过"), "{s}");
        assert!(!s.contains("没处理的文件"), "{s}");
        assert!(
            !s.contains("文件已经准备好了"),
            "没有输出文件时不提两条路: {s}"
        );
    }

    #[test]
    fn 整理结果列太多时只显示前几个并说明还有多少() {
        let mut o = outcome();
        for i in 0..21 {
            o.kept.push(run(&format!("/x/{i}.gpx")));
        }
        for i in 0..9 {
            o.skipped
                .push(SkipNote::new(format!("/x/bad{i}.gpx"), "看不懂"));
        }
        o.zips = 2;
        let s = import_report(&o);

        assert_eq!(count(&s, "  ① "), 20, "最多列 20 次: {s}");
        assert!(s.contains("…… 还有 1 次"), "{s}");
        assert_eq!(count(&s, "  - /x/bad"), 8, "最多列 8 个跳过: {s}");
        assert!(s.contains("…… 还有 1 个"), "{s}");
        assert!(s.contains("已自动解开 2 个压缩包"), "{s}");
    }

    /// 20 次 / 8 个正好是上限：这时候不该出现「还有 0 次」这种话。
    #[test]
    fn 正好到上限时不写还有多少() {
        let mut o = outcome();
        for i in 0..20 {
            o.kept.push(run(&format!("/x/{i}.gpx")));
        }
        for i in 0..8 {
            o.skipped
                .push(SkipNote::new(format!("/x/bad{i}.gpx"), "看不懂"));
        }
        let s = import_report(&o);
        assert_eq!(count(&s, "  ① "), 20, "{s}");
        assert_eq!(count(&s, "  - /x/bad"), 8, "{s}");
        assert!(!s.contains("…… 还有"), "到上限不该提示还有: {s}");
    }

    #[test]
    fn 整理结果里写明合并和已导过的份数() {
        let mut o = outcome();
        o.merged
            .push((run("/x/a.gpx"), "和 /x/b.tcx 是同一次".to_string()));
        o.already.push(run("/x/old.gpx"));
        o.written.push(PathBuf::from("/tmp/ready/a.tcx"));
        let s = import_report(&o);
        assert!(
            s.contains("合并掉的重复（同一次运动的多份文件）：1 份"),
            "{s}"
        );
        assert!(s.contains("和 /x/b.tcx 是同一次"), "{s}");
        assert!(s.contains("之前已经导过、这次跳过：1 次"), "{s}");
        assert!(s.contains("文件已经准备好了：/tmp/ready"), "{s}");
    }

    #[test]
    fn 写入手表的结果带上目录和失败原因() {
        let mut rep = crate::activity::model::ActivityPushReport {
            ok: 2,
            fail: 1,
            folder: "GARMIN/Activity".to_string(),
            ..Default::default()
        };
        rep.failed
            .push(("a.fit".to_string(), "写不进去".to_string()));
        rep.notes.push("手表存储只剩 3MB".to_string());
        let s = push_report(&rep, 0);
        assert!(
            s.contains("成功 2 个 / 共 3 个，失败 1 个（目录 GARMIN/Activity）"),
            "{s}"
        );
        assert!(s.contains("失败  a.fit —— 写不进去"), "{s}");
        assert!(s.contains("提示  手表存储只剩 3MB"), "{s}");

        // 传了总数就以总数为准
        let s = push_report(&rep, 5);
        assert!(s.contains("共 5 个"), "{s}");
    }

    #[test]
    fn 传输结果分本次传输和带总数两种说法() {
        let mut rep = UploadReport {
            ok: 2,
            ..Default::default()
        };
        rep.verified.push(VerifiedUpload {
            name: "a.mp3".into(),
            fingerprint: [0; 32],
            content_hash: [0; 32],
        });
        let s = transfer_report(&rep, 0);
        assert!(s.starts_with("完成本次传输："), "{s}");
        assert!(!s.contains("（共"), "没给总数就别编一个: {s}");
        assert!(s.contains("读回校验一致 1 首"), "{s}");

        let s = transfer_report(&rep, 3);
        assert!(s.starts_with("完成："), "{s}");
        assert!(s.ends_with("（共 3 首）\n"), "{s}");
    }

    #[test]
    fn 传输结果里没验上的超过五首要说明还有多少() {
        let mut rep = UploadReport::default();
        for i in 0..6 {
            rep.unverified
                .push((format!("s{i}.mp3"), "读回是空的".to_string()));
        }
        rep.missing.push("丢了.mp3".to_string());
        rep.failed
            .push(("坏了.mp3".to_string(), "接口报错".to_string()));
        rep.mismatch
            .push(("不符.mp3".to_string(), "哈希不同".to_string()));
        rep.notes.push("ffmpeg 不可用".to_string());

        let s = transfer_report(&rep, 6);
        assert_eq!(count(&s, "  没验上  s"), 5, "最多逐条列 5 首: {s}");
        assert!(s.contains("还有 1 首同类情况"), "{s}");
        assert!(s.contains("未出现  丢了.mp3"), "{s}");
        assert!(s.contains("内容不符 不符.mp3 —— 哈希不同"), "{s}");
        assert!(s.contains("失败    坏了.mp3 —— 接口报错"), "{s}");
        assert!(s.contains("提示    ffmpeg 不可用"), "{s}");
    }

    #[test]
    fn 巡检全好时打勾有问题时逐条列() {
        let good = VerifyReport {
            expected: 3,
            ok: 3,
            ..Default::default()
        };
        let s = verify_report(&good);
        assert!(s.contains("应查 3 首，内容完好 3 首"), "{s}");
        assert!(s.contains("✓ 全部正常"), "{s}");

        let bad = VerifyReport {
            expected: 3,
            ok: 1,
            missing: vec!["丢了.mp3".into()],
            corrupt: vec![("坏了.mp3".into(), "第 10 字节不同".into())],
            unreadable: vec![("读不了.mp3".into(), "固件不支持".into())],
        };
        let s = verify_report(&bad);
        assert!(!s.contains("✓ 全部正常"), "{s}");
        assert!(s.contains("丢失    丢了.mp3"), "{s}");
        assert!(s.contains("内容不符 坏了.mp3 —— 第 10 字节不同"), "{s}");
        assert!(s.contains("无法读回 读不了.mp3 —— 固件不支持"), "{s}");
    }

    #[test]
    fn 人读的字节数不是裸数字() {
        assert_eq!(human(0), "0 B");
        assert!(human(1536).contains('K'), "{}", human(1536));
        assert!(
            human(5 * 1024 * 1024).contains('M'),
            "{}",
            human(5 * 1024 * 1024)
        );
    }
}
