//! 通用小工具

use crate::model::{UploadReport, VerifyReport};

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

/// 打印「整理运动数据」的结果。
pub fn print_import_report(o: &crate::activity::ImportOutcome) {
    println!(
        "\n整理完成：可用 {} 次运动，输出 {} 个 TCX",
        o.kept.len(),
        o.written.len()
    );
    if o.zips > 0 {
        println!("（已自动解开 {} 个压缩包，不用你手动解压）", o.zips);
    }
    for a in o.kept.iter().take(20) {
        println!("  ① {}  ← {}", a.brief(), pretty_path(&a.source));
    }
    if o.kept.len() > 20 {
        println!("  …… 还有 {} 次", o.kept.len() - 20);
    }
    if !o.merged.is_empty() {
        println!(
            "\n合并掉的重复（同一次运动的多份文件）：{} 份",
            o.merged.len()
        );
        for (a, why) in o.merged.iter().take(5) {
            println!("  - {}  {}", a.brief(), why);
        }
    }
    if !o.already.is_empty() {
        println!("\n之前已经导过、这次跳过：{} 次", o.already.len());
    }
    if !o.skipped.is_empty() {
        println!("\n没处理的文件：{} 个", o.skipped.len());
        for s in o.skipped.iter().take(8) {
            println!("  - {}  {}", s.path.display(), s.reason);
        }
        if o.skipped.len() > 8 {
            println!("  …… 还有 {} 个", o.skipped.len() - 8);
        }
    }
    if !o.written.is_empty() {
        println!("\n文件已经准备好了：{}", o.ready_dir.display());
        println!("两条路，挑一条：");
        println!(
            "  · 没有数据线：打开 https://connect.garmin.cn ，点右上角的云朵图标 → 导入数据，把这些文件拖进去"
        );
        println!(
            "  · 有数据线：插上手表（手表上选「文件传输」），把刚才那句话再跑一遍，我直接写进去"
        );
    }
}

/// 打印「写进手表」的结果。
pub fn print_activity_push(rep: &crate::activity::model::ActivityPushReport, total: usize) {
    println!(
        "\n写入手表：成功 {} 个 / 共 {} 个，失败 {} 个（目录 {}）",
        rep.ok,
        if total > 0 { total } else { rep.ok + rep.fail },
        rep.fail,
        rep.folder
    );
    for (name, err) in &rep.failed {
        println!("  失败  {name} —— {err}");
    }
    for note in &rep.notes {
        println!("  提示  {note}");
    }
}

/// 打印一次传输结果。CLI 和 TUI 退出后都调用它，避免两处打印逻辑各写一遍、日后改漏。
///
/// `total` 为本次计划要传的首数，为 0 时不显示「共 N 首」。
pub fn print_report(rep: &UploadReport, total: usize) {
    let suffix = if total > 0 {
        format!("（共 {total} 首）")
    } else {
        String::new()
    };
    println!(
        "完成{}：读回校验一致 {} 首，没验上 {} 首，失败 {} 首，未出现 {} 首，内容不符 {} 首{suffix}",
        if total > 0 { "" } else { "本次传输" },
        rep.hash_verified(),
        rep.unverified.len(),
        rep.fail,
        rep.missing.len(),
        rep.mismatch.len()
    );
    for (name, err) in &rep.failed {
        println!("  失败    {name} —— {err}");
    }
    for name in &rep.missing {
        println!("  未出现  {name}（手表静默丢弃，下次会用新名字重传）");
    }
    for (name, err) in &rep.mismatch {
        println!("  内容不符 {name} —— {err}（下次会用新名字重传）");
    }
    for (name, err) in rep.unverified.iter().take(5) {
        println!("  没验上  {name} —— {err}（不能当成送进去了，拔线重插再看一眼）");
    }
    if rep.unverified.len() > 5 {
        println!("  没验上  还有 {} 首同类情况", rep.unverified.len() - 5);
    }
    for note in &rep.notes {
        println!("  提示    {note}");
    }
}

/// 打印主动巡检（ferry verify）的结果。
pub fn print_verify_report(rep: &VerifyReport) {
    println!(
        "\n巡检完成：应查 {} 首，内容完好 {} 首，丢失 {} 首，内容不符 {} 首，无法读回 {} 首",
        rep.expected,
        rep.ok,
        rep.missing.len(),
        rep.corrupt.len(),
        rep.unreadable.len()
    );
    if rep.is_clean() {
        println!("✓ 全部正常：传过的歌都还在手表上，内容也和传上去时一致。");
    }
    for name in &rep.missing {
        println!(
            "  丢失    {name}（账本记着传过，但手表上找不到——可能被删或换了表，重传会换新名字）"
        );
    }
    for (name, detail) in &rep.corrupt {
        println!("  内容不符 {name} —— {detail}（建议用 --force 重传）");
    }
    for (name, reason) in &rep.unreadable {
        println!("  无法读回 {name} —— {reason}（只确认了文件在，没能校验内容；某些固件会这样）");
    }
}
