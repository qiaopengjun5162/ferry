//! `.m3u8` 播放清单。
//!
//! 佳明手表没有真正的「播放列表对象」——走 MTP playlist API 会被固件拒绝
//! （同赛道的 pelican 实测过）。但把 `.m3u8` 这种纯文本清单**当成普通文件**
//! 放进音乐目录，手表就会把它读成一个歌单。所以这里只做两件事：
//! 拼文本、判断哪些文件是我们自己生成的清单。
//!
//! 清单一律用「新名字」上传（账本烧名），旧清单先删掉再放新的，
//! 这样既不会撞上幽灵条目 bug，也不会在手表里越堆越多。

use crate::config::AUDIO_EXTS;
use crate::ledger::strip_seq_tag;
use crate::model::StoredTrack;
use std::io::Write;

/// 扩展名（不含点）
pub const EXT: &str = "m3u8";

/// 一个清单最多列多少首。太大有些固件读不动，超过就截断。
pub const MAX_TRACKS: usize = 2000;

/// 生成清单内容：`#EXTM3U` 头 + 每行一个文件名。
///
/// - 只列音频文件（清单自己不能列进清单，否则会自我引用）
/// - 按名字排序，保证同一批歌每次生成的清单内容一致
pub fn build(tracks: &[StoredTrack]) -> String {
    let mut names: Vec<&str> = tracks
        .iter()
        .map(|t| t.name.as_str())
        .filter(|n| is_audio_name(n) && !is_generated(n))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.truncate(MAX_TRACKS);

    let mut out = String::with_capacity(16 + names.iter().map(|n| n.len() + 1).sum::<usize>());
    out.push_str("#EXTM3U\n");
    for name in names {
        out.push_str(name);
        out.push('\n');
    }
    out
}

/// 这个手表文件是不是 Ferry 生成的清单（带账本序号标签的 .m3u8）。
pub fn is_generated(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(&format!(".{EXT}")) && strip_seq_tag(name).is_some()
}

/// 目录里已存在的、我们生成过的清单文件名（重新生成前要先删掉旧的）。
pub fn generated_names(tracks: &[StoredTrack]) -> Vec<String> {
    tracks
        .iter()
        .filter(|t| is_generated(&t.name))
        .map(|t| t.name.clone())
        .collect()
}

fn is_audio_name(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ext)) => AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()),
        None => false,
    }
}

/// 把清单内容写到临时文件，交给上传流程。返回的临时文件在离开作用域时自动删除。
pub fn write_temp(content: &str) -> anyhow::Result<tempfile::NamedTempFile> {
    let mut f = tempfile::Builder::new()
        .prefix("ferry-playlist-")
        .suffix(&format!(".{EXT}"))
        .rand_bytes(8)
        .tempfile()?;
    f.write_all(content.as_bytes())?;
    f.flush()?;
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> StoredTrack {
        StoredTrack { name: name.to_string(), size: 1 }
    }

    #[test]
    fn build_has_header_and_sorted_audio_only() {
        let tracks = vec![
            track("b-歌.mp3"),
            track("a-歌.flac"),
            track("歌单-pl000001.m3u8"), // 自己生成过的清单，不能再列进去
            track("封面.jpg"),
        ];
        let out = build(&tracks);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "#EXTM3U");
        assert_eq!(lines[1], "a-歌.flac", "按名字排序");
        assert_eq!(lines[2], "b-歌.mp3");
        assert_eq!(lines.len(), 3, "清单自己和图片都不能列进去");
    }

    #[test]
    fn empty_dir_gives_header_only() {
        assert_eq!(build(&[]), "#EXTM3U\n");
    }

    #[test]
    fn recognizes_only_our_own_playlists() {
        assert!(is_generated("我的歌单-pl000012.m3u8"));
        assert!(is_generated("pl000012-旧格式.m3u8"), "旧账本前缀格式也要认");
        assert!(!is_generated("我自己放的.m3u8"), "用户手放的清单不归我们管");
        assert!(!is_generated("晴天-pl000012.mp3"), "歌不是清单");
    }

    #[test]
    fn generated_names_filters_tracks() {
        let tracks = vec![
            track("歌单-pl000001.m3u8"),
            track("歌-pl000002.mp3"),
        ];
        assert_eq!(generated_names(&tracks), vec!["歌单-pl000001.m3u8".to_string()]);
    }
}
