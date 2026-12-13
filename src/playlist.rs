//! 播放清单：自己写路径，别让手表自己修。
//!
//! 佳明有个坑：手表会扫描 `Music` 以外的 m3u8，并把路径写坏进本地数据库，
//! 删掉文件也残留「幽灵歌单」。所以两条硬规矩写死在这里：
//!   1. 路径写绝对值 `0:/MUSIC/xxx.mp3`，不写相对路径（955 上相对路径会截断）；
//!   2. 换行用 CRLF，播放清单最后发布。
//!
//! 这一层只造字节和排顺序，不碰 MTP。最后发布由 `move_playlists_last` 保证，
//! 调用方在上传前调一次即可——谁也不能再偷偷把清单挪到歌前面。

use crate::model::RemoteSong;
use crate::plan::sanitize_remote_name;

/// 佳明认得的清单后缀。播放清单不走转码，和音频分开处理。
pub fn is_playlist(ext: &str) -> bool {
    matches!(
        ext.trim_start_matches('.').to_ascii_lowercase().as_str(),
        "m3u" | "m3u8" | "pls" | "wpl" | "zpl"
    )
}

/// 清单里的一行：绝对路径 + CRLF。文件名先过一遍 FAT 清洗，避免手表显示乱码。
fn track_line(name: &str) -> String {
    format!("0:/MUSIC/{}\r\n", sanitize_remote_name(name))
}

/// 渲染一份 m3u8。`names` 是**手表上的文件名**，不是本机文件路径；
/// 清单自己的名字只用于落盘文件名，不写进内容，免得被手表当成路径。
pub fn render(names: &[&str]) -> String {
    let mut out = String::from("#EXTM3U\r\n");
    for name in names {
        out.push_str(&track_line(name));
    }
    out
}

/// 把清单排到待传列表末尾（稳定排序：歌之间的顺序不变，清单之间也不变）。
pub fn move_playlists_last(items: &mut Vec<RemoteSong>) {
    let mut songs = Vec::with_capacity(items.len());
    let mut lists = Vec::new();
    for item in items.drain(..) {
        if is_playlist(&item.ext) {
            lists.push(item);
        } else {
            songs.push(item);
        }
    }
    songs.extend(lists);
    *items = songs;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, ext: &str) -> RemoteSong {
        RemoteSong {
            path: format!("/tmp/{name}").into(),
            local_name: name.to_string(),
            remote_name: name.to_string(),
            size: 100,
            ext: ext.to_string(),
            fingerprint: [0u8; 32],
        }
    }

    #[test]
    fn 清单用绝对路径和_crlf() {
        let text = render(&["晴天.mp3", "夜曲.m4a"]);
        assert_eq!(
            text,
            "#EXTM3U\r\n0:/MUSIC/晴天.mp3\r\n0:/MUSIC/夜曲.m4a\r\n"
        );
    }

    #[test]
    fn 清单里不出现相对路径() {
        let text = render(&["晴天.mp3"]);
        assert!(text.contains("0:/MUSIC/晴天.mp3"), "{text}");
        assert!(!text.contains("MUSIC\\"), "{text}");
        assert!(!text.lines().any(|l| l.starts_with("./")), "{text}");
    }

    #[test]
    fn 非法字符先洗干净再写进清单() {
        let text = render(&["a:b?c.mp3"]);
        assert!(text.contains("a_b_c.mp3"), "{text}");
    }

    #[test]
    fn 只有清单后缀算清单() {
        for ext in ["m3u", "M3U8", ".pls", "wpl", "zpl"] {
            assert!(is_playlist(ext), "{ext}");
        }
        for ext in ["mp3", "flac", "txt", ""] {
            assert!(!is_playlist(ext), "{ext}");
        }
    }

    #[test]
    fn 清单被挪到最后且其余顺序不变() {
        let mut items = vec![
            remote("a.mp3", "mp3"),
            remote("list.m3u8", "m3u8"),
            remote("b.mp3", "mp3"),
            remote("other.pls", "pls"),
        ];
        move_playlists_last(&mut items);
        let names: Vec<&str> = items.iter().map(|i| i.remote_name.as_str()).collect();
        assert_eq!(names, ["a.mp3", "b.mp3", "list.m3u8", "other.pls"]);
    }

    #[test]
    fn 没有清单时什么都不动() {
        let mut items = vec![remote("a.mp3", "mp3"), remote("b.mp3", "mp3")];
        move_playlists_last(&mut items);
        assert_eq!(items[0].remote_name, "a.mp3");
        assert_eq!(items[1].remote_name, "b.mp3");
    }
}
