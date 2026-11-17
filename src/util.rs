//! 通用小工具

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
    if n == 0 { 8 * 1024 * 1024 } else { sum / n }
}
