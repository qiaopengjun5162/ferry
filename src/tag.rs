//! 音频标签层。
//!
//! 佳明手表靠 ID3 的 genre（流派）字段区分「音乐 / 播客 / 有声书」，
//! 光把文件放进对应文件夹是不够的：没有 genre 标签的音频会被归到音乐，
//! 甚至整个不显示（佳明官方支持文档明确要求 ID3 元数据才能正确分类）。
//!
//! 这一层在上传前用 ffmpeg 把文件**复制一份**并写入正确的 genre，
//! 绝不改动用户的原始文件。音乐目录不需要打标签，直接用原文件。

use crate::config::FFMPEG_BIN;
use crate::folder::TargetFolder;
use crate::model::RemoteSong;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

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
    let dst = temp_path(ext)?;
    // 关键：只用 `-c copy` 改标签，不要加 `-map 0:a:0`。
    // 后者会丢掉封面图等附加数据，实测让 3MB 的文件缩水 40KB。
    // 现在的参数只多写一个 genre 字段，文件仅变大几个字节。
    let mut child = Command::new(FFMPEG_BIN)
        .arg("-nostdin")
        .arg("-v").arg("error")
        .arg("-y")
        .arg("-i").arg(src)
        .arg("-c").arg("copy")
        .arg("-metadata").arg(format!("genre={genre}"))
        .arg(&dst)
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| anyhow::anyhow!("无法启动 {FFMPEG_BIN}（没安装？）: {e}"))?;

    // ffmpeg 卡死会挂住整个上传线程。给它一个超时，到点就杀掉并回收。
    if !wait_with_timeout(&mut child, Duration::from_secs(120))? {
        let _ = std::fs::remove_file(&dst);
        anyhow::bail!("{FFMPEG_BIN} 超过 120 秒未结束，已终止");
    }
    Ok(dst)
}

/// 轮询子进程直到结束；超过 timeout 则 kill + wait 回收，返回 false。
fn wait_with_timeout(child: &mut Child, timeout: Duration) -> anyhow::Result<bool> {
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(true);
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 用 tempfile 生成不可预测的临时文件名（create-new，避免被符号链接抢注）。
/// 文件已存在且为空，ffmpeg 用 -y 覆盖写入；StagedFile 离开作用域会删除。
fn temp_path(ext: &str) -> anyhow::Result<PathBuf> {
    let ext = if ext.is_empty() { "mp3" } else { ext };
    let file = tempfile::Builder::new()
        .prefix("garmin-music-tag-")
        .suffix(&format!(".{ext}"))
        .rand_bytes(8)
        .tempfile()?;
    Ok(file.into_temp_path().to_path_buf())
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
    fn temp_names_are_unique_and_unpredictable() {
        let a = temp_path("mp3").unwrap();
        let b = temp_path("mp3").unwrap();
        assert_ne!(a, b);
        assert!(a.extension().and_then(|e| e.to_str()) == Some("mp3"));
        // 随机后缀，不再是「进程名+PID+递增序号」这种可预测形式
        let name_a = a.file_name().unwrap().to_string_lossy();
        let name_b = b.file_name().unwrap().to_string_lossy();
        assert_ne!(name_a, name_b);
        assert!(!name_a.contains(&std::process::id().to_string()), "不应含可预测的 PID: {name_a}");
    }
}
