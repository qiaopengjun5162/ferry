//! 音频标签层。
//!
//! 佳明手表靠 ID3 的 genre（流派）字段区分「音乐 / 播客 / 有声书」，
//! 光把文件放进对应文件夹是不够的：没有 genre 标签的音频会被归到音乐，
//! 甚至整个不显示（佳明官方支持文档明确要求 ID3 元数据才能正确分类）。
//!
//! 这一层在上传前用 ffmpeg 把文件**复制一份**并写入正确的 genre，
//! 绝不改动用户的原始文件。音乐目录不需要打标签，直接用原文件。

use crate::folder::TargetFolder;
use crate::model::RemoteSong;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// 每个目录需要的 genre 值；音乐目录返回 `None`（原样传，不碰标签）。
pub fn genre_for(folder: TargetFolder) -> Option<&'static str> {
    match folder {
        TargetFolder::Music => None,
        TargetFolder::Podcasts => Some("Podcast"),
        TargetFolder::Audiobooks => Some("Audiobook"),
    }
}

/// 一次上传要用的文件：可能是原文件，也可能是打好标签的临时副本。
/// 临时副本在 `StagedFile` 离开作用域时自动删除。
pub struct StagedFile {
    /// 真正发给手表的文件路径
    pub path: PathBuf,
    temp: Option<PathBuf>,
    /// ffmpeg 不可用时给用户的提示（此时用的是原文件）
    pub note: Option<String>,
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(p) = &self.temp {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 为一首歌准备上传文件。
/// - 音乐目录：直接返回原文件路径，零开销。
/// - 播客 / 有声书：复制到临时目录并打上 genre；ffmpeg 缺失或失败时
///   退化为原文件（不阻断传输），并在 `note` 里说明，让结果可解释。
pub fn stage(song: &RemoteSong, folder: TargetFolder) -> StagedFile {
    let Some(genre) = genre_for(folder) else {
        return StagedFile { path: song.path.clone(), temp: None, note: None };
    };

    match tag_copy(&song.path, &song.ext, genre) {
        Ok(p) => StagedFile { path: p.clone(), temp: Some(p), note: None },
        Err(e) => StagedFile {
            path: song.path.clone(),
            temp: None,
            note: Some(format!(
                "「{}」未能写入 {genre} 标签（{e}），已用原文件传输，手表可能归类不准",
                song.remote_name
            )),
        },
    }
}

fn tag_copy(src: &Path, ext: &str, genre: &str) -> anyhow::Result<PathBuf> {
    let _ = ext; // 保留参数：将来若某格式要特殊处理可在此分支
    let dst = temp_path(ext);
    // 关键：只用 `-c copy` 改标签，不要加 `-map 0:a:0`。
    // 后者会丢掉封面图等附加数据，实测让 3MB 的文件缩水 40KB。
    // 现在的参数只多写一个 genre 字段，文件仅变大几个字节。
    let status = Command::new("ffmpeg")
        .arg("-nostdin")
        .arg("-v").arg("error")
        .arg("-y")
        .arg("-i").arg(src)
        .arg("-c").arg("copy")
        .arg("-metadata").arg(format!("genre={genre}"))
        .arg(&dst)
        .status()?;
    if !status.success() {
        let _ = std::fs::remove_file(&dst);
        anyhow::bail!("ffmpeg 退出码非 0");
    }
    Ok(dst)
}

fn temp_path(ext: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let ext = if ext.is_empty() { "mp3" } else { ext };
    let name = format!("garmin-music-tag-{}-{n}.{ext}", std::process::id());
    std::env::temp_dir().join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genre_only_for_spoken_word_folders() {
        assert_eq!(genre_for(TargetFolder::Music), None);
        assert_eq!(genre_for(TargetFolder::Podcasts), Some("Podcast"));
        assert_eq!(genre_for(TargetFolder::Audiobooks), Some("Audiobook"));
    }

    #[test]
    fn temp_names_are_unique() {
        let a = temp_path("mp3");
        let b = temp_path("mp3");
        assert_ne!(a, b);
        assert!(a.extension().and_then(|e| e.to_str()) == Some("mp3"));
    }
}
