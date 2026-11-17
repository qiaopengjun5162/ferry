//! 通用小工具

use crate::model::{UploadReport, VerifyReport};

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

/// 统一打印一次传输结果。CLI 和 TUI 退出后都调用它，避免两处打印逻辑各写一遍、日后改漏。
///
/// `total` 为本次计划要传的首数，为 0 时不显示「共 N 首」。
pub fn print_report(rep: &UploadReport, total: usize) {
    let suffix = if total > 0 { format!("（共 {total} 首）") } else { String::new() };
    println!(
        "完成{}：读回校验一致 {} 首，失败 {} 首，未出现 {} 首，内容不符 {} 首{suffix}",
        if total > 0 { "" } else { "本次传输" },
        rep.hash_verified(),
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
        println!("  丢失    {name}（账本记着传过，但手表上找不到——可能被删或换了表，重传会换新名字）");
    }
    for (name, detail) in &rep.corrupt {
        println!("  内容不符 {name} —— {detail}（建议用 --force 重传）");
    }
    for (name, reason) in &rep.unreadable {
        println!("  无法读回 {name} —— {reason}（只确认了文件在，没能校验内容；某些固件会这样）");
    }
}
