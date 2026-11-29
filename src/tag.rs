//! 音频标签 / 转码层。
//!
//! 两件事：
//!
//! 1. **分类标签**。佳明手表靠 ID3 的 genre（流派）字段区分「音乐 / 播客 / 有声书」，
//!    光把文件放进对应文件夹是不够的：没有 genre 标签的音频会被归到音乐，
//!    甚至整个不显示（佳明官方支持文档明确要求 ID3 元数据才能正确分类）。
//! 2. **格式转码**。佳明固件解不了 FLAC / OPUS / AIFF 这些格式，直接传进去放不出声。
//!    这一层用 ffmpeg 自动转成 192kbps MP3，无损曲库也能进表。
//!
//! 所有改动都发生在**临时副本**上，绝不碰用户的原始文件；
//! `StagedFile` 离开作用域时自动删除副本。

use crate::config::FFMPEG_BIN;
use crate::folder::TargetFolder;
use crate::model::RemoteSong;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// 转码目标码率。192k 对运动手表 + 蓝牙耳机足够，文件也不会太占地方。
const TRANSCODE_BITRATE: &str = "192k";

/// ffmpeg 单文件处理超时。卡死就杀掉，别挂住整个上传线程。
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(120);

/// 佳明固件解不了的格式，上传前必须转成 MP3。
pub fn needs_transcode(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "flac" | "opus" | "aiff" | "aif" | "ape" | "wv"
    )
}

/// 是不是音频文件。播放清单（.m3u8）要走原样上传，不能交给 ffmpeg。
pub fn is_audio(ext: &str) -> bool {
    let ext = ext.to_ascii_lowercase();
    crate::config::AUDIO_EXTS.contains(&ext.as_str())
}

/// 每个目录需要的 genre 值；音乐目录返回 `None`（不改标签）。
pub fn genre_for(folder: TargetFolder) -> Option<&'static str> {
    match folder {
        TargetFolder::Music => None,
        TargetFolder::Podcasts => Some("Podcast"),
        TargetFolder::Audiobooks => Some("Audiobook"),
    }
}

/// 一首歌在发出去之前要经过的处理方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferMode {
    /// 原样传，一个字节都不碰（音乐目录里佳明原生支持的格式，零开销）
    Copy,
    /// 只改标签（`-c copy`）：文件大小基本不变，封面等附加数据都保留
    TagOnly,
    /// 重新编码成 MP3（无损 / 冷门格式）
    Transcode,
}

/// 决定怎么处理：格式不支持就转码；播客 / 有声书要写 genre 就得改标签。
pub fn transfer_mode(ext: &str, folder: TargetFolder) -> TransferMode {
    if needs_transcode(ext) {
        return TransferMode::Transcode;
    }
    if genre_for(folder).is_some() {
        TransferMode::TagOnly
    } else {
        TransferMode::Copy
    }
}

/// 需要转码的歌，手表上的**文件名和文件类型都得按 MP3 算**，
/// 否则会出现「名字叫 .flac、内容其实是 MP3」的怪文件，佳明可能直接拒收。
///
/// 必须在账本烧名之前调用——烧名时会把扩展名拼进文件名。
/// 返回需要转码的歌曲数（供界面提示「其中 N 首会自动转码」）。
pub fn normalize_extensions(items: &mut [RemoteSong]) -> usize {
    let mut n = 0;
    for item in items.iter_mut() {
        if needs_transcode(&item.ext) {
            item.ext = "mp3".to_string();
            item.remote_name = replace_ext(&item.remote_name, "mp3");
            n += 1;
        }
    }
    n
}

fn replace_ext(name: &str, ext: &str) -> String {
    match Path::new(name).file_stem().and_then(|s| s.to_str()) {
        Some(stem) => format!("{stem}.{ext}"),
        None => format!("{name}.{ext}"),
    }
}

/// 一次上传要用的文件：可能是原文件，也可能是打好标签 / 转码后的临时副本。
pub struct StagedFile {
    /// 真正发给手表的文件路径
    pub path: PathBuf,
    temp: Option<PathBuf>,
    /// 降级时给用户的提示（此时用的是原文件）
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
/// - 音乐目录 + 原生格式：直接返回原文件，零开销。
/// - 播客 / 有声书：复制一份并打上 genre（保留原有 artist/album 等标签）。
/// - 无损 / 冷门格式：转成 192k MP3。
///
/// ffmpeg 缺失或失败时退化为原文件（不阻断传输），并在 `note` 里说明，
/// 让结果可解释——绝不悄悄假装成功。
pub fn stage(song: &RemoteSong, folder: TargetFolder) -> StagedFile {
    let src_ext = Path::new(&song.path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_else(|| song.ext.to_ascii_lowercase());

    // 播放清单之类的非音频文件原样传
    if !is_audio(&src_ext) {
        return StagedFile {
            path: song.path.clone(),
            temp: None,
            note: None,
        };
    }

    let mode = transfer_mode(&src_ext, folder);
    if mode == TransferMode::Copy {
        return StagedFile {
            path: song.path.clone(),
            temp: None,
            note: None,
        };
    }

    let genre = genre_for(folder);
    match remux(&song.path, &src_ext, mode, genre) {
        Ok(p) => StagedFile {
            path: p.clone(),
            temp: Some(p),
            note: None,
        },
        Err(e) => {
            let note = match mode {
                TransferMode::Transcode => format!(
                    "「{}」转成 MP3 失败（{e}），已用原文件传输，手表多半放不出声音",
                    song.remote_name
                ),
                _ => format!(
                    "「{}」未能写入 {} 标签（{e}），已用原文件传输，手表可能归类不准",
                    song.remote_name,
                    genre.unwrap_or("genre")
                ),
            };
            StagedFile {
                path: song.path.clone(),
                temp: None,
                note: Some(note),
            }
        }
    }
}

fn remux(
    src: &Path,
    src_ext: &str,
    mode: TransferMode,
    genre: Option<&str>,
) -> anyhow::Result<PathBuf> {
    let out_ext = match mode {
        TransferMode::Transcode => "mp3",
        _ if src_ext.is_empty() => "mp3",
        _ => src_ext,
    };
    let dst = temp_path(out_ext)?;

    let mut cmd = Command::new(FFMPEG_BIN);
    cmd.arg("-nostdin")
        .arg("-v")
        .arg("error")
        .arg("-y")
        .arg("-i")
        .arg(src);
    // 显式保留原有元数据（artist / album / track / year），只覆盖 genre。
    cmd.arg("-map_metadata").arg("0");
    match mode {
        TransferMode::Transcode => {
            // 重新编码：-vn 丢掉封面等附加流（否则 ffmpeg 会试图把它当视频编码），
            // 音频按目标码率编 MP3。
            cmd.arg("-vn")
                .arg("-c:a")
                .arg("libmp3lame")
                .arg("-b:a")
                .arg(TRANSCODE_BITRATE)
                .arg("-id3v2_version")
                .arg("3");
        }
        _ => {
            // 只改标签：-c copy，封面等附加数据原样保留。
            // 不要加 `-map 0:a:0`，那会丢掉封面，实测让 3MB 的文件缩水 40KB。
            cmd.arg("-c").arg("copy");
        }
    }
    if let Some(g) = genre {
        cmd.arg("-metadata").arg(format!("genre={g}"));
    }
    cmd.arg(&dst).stdin(Stdio::null());

    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("无法启动 {FFMPEG_BIN}（没安装？）: {e}"))?;

    let status = match wait_with_timeout(&mut child, FFMPEG_TIMEOUT)? {
        Some(s) => s,
        None => {
            let _ = std::fs::remove_file(&dst);
            anyhow::bail!(
                "{FFMPEG_BIN} 超过 {} 秒未结束，已终止",
                FFMPEG_TIMEOUT.as_secs()
            );
        }
    };
    // 退出码非 0 = 处理失败。以前这里不看退出码，会把半截/空文件当成成果传上去。
    if !status.success() {
        let _ = std::fs::remove_file(&dst);
        anyhow::bail!("{FFMPEG_BIN} 退出码 {:?}", status.code());
    }
    let size = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        let _ = std::fs::remove_file(&dst);
        anyhow::bail!("{FFMPEG_BIN} 没有产出内容");
    }
    Ok(dst)
}

/// 轮询子进程直到结束；超过 timeout 则 kill + wait 回收，返回 `None`。
fn wait_with_timeout(child: &mut Child, timeout: Duration) -> anyhow::Result<Option<ExitStatus>> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 用 tempfile 生成不可预测的临时文件名（create-new，避免被符号链接抢注）。
/// 文件已存在且为空，ffmpeg 用 -y 覆盖写入；StagedFile 离开作用域会删除。
fn temp_path(ext: &str) -> anyhow::Result<PathBuf> {
    let ext = if ext.is_empty() { "mp3" } else { ext };
    let file = tempfile::Builder::new()
        .prefix("ferry-tag-")
        .suffix(&format!(".{ext}"))
        .rand_bytes(8)
        .tempfile()?;
    Ok(file.into_temp_path().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(name: &str, ext: &str) -> RemoteSong {
        RemoteSong {
            path: format!("/tmp/{name}").into(),
            local_name: name.to_string(),
            remote_name: name.to_string(),
            size: 1,
            ext: ext.to_string(),
            fingerprint: [0u8; 32],
        }
    }

    #[test]
    fn genre_only_for_spoken_word_folders() {
        assert_eq!(genre_for(TargetFolder::Music), None);
        assert_eq!(genre_for(TargetFolder::Podcasts), Some("Podcast"));
        assert_eq!(genre_for(TargetFolder::Audiobooks), Some("Audiobook"));
    }

    #[test]
    fn flags_formats_garmin_cannot_decode() {
        for ext in ["flac", "FLAC", "opus", "aiff", "ape", "wv"] {
            assert!(needs_transcode(ext), "{ext} 应该转码");
        }
        for ext in ["mp3", "m4a", "wav", "aac", "ogg", "wma"] {
            assert!(!needs_transcode(ext), "{ext} 不该转码");
        }
    }

    #[test]
    fn transfer_mode_depends_on_format_and_folder() {
        // 音乐 + 原生格式：零开销原样传
        assert_eq!(
            transfer_mode("mp3", TargetFolder::Music),
            TransferMode::Copy
        );
        // 播客即使格式支持，也得写 genre
        assert_eq!(
            transfer_mode("mp3", TargetFolder::Podcasts),
            TransferMode::TagOnly
        );
        // 无损格式不管放哪都要转
        assert_eq!(
            transfer_mode("flac", TargetFolder::Music),
            TransferMode::Transcode
        );
        assert_eq!(
            transfer_mode("flac", TargetFolder::Audiobooks),
            TransferMode::Transcode
        );
    }

    #[test]
    fn normalize_switches_transcoded_files_to_mp3() {
        let mut items = vec![
            song("无损.flac", "flac"),
            song("普通.mp3", "mp3"),
            song("清单.m3u8", "m3u8"),
        ];
        let n = normalize_extensions(&mut items);
        assert_eq!(n, 1, "只有 flac 需要转码");
        assert_eq!(items[0].ext, "mp3");
        assert_eq!(items[0].remote_name, "无损.mp3", "文件名扩展名也要跟着改");
        assert_eq!(items[1].ext, "mp3");
        assert_eq!(items[1].remote_name, "普通.mp3", "本来就不用转，保持原样");
        assert_eq!(items[2].ext, "m3u8", "播放清单不受影响");
    }

    #[test]
    fn audio_ext_check_excludes_playlists() {
        assert!(is_audio("MP3"));
        assert!(is_audio("flac"));
        assert!(!is_audio("m3u8"));
        assert!(!is_audio("jpg"));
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
        assert!(
            !name_a.contains(&std::process::id().to_string()),
            "不应含可预测的 PID: {name_a}"
        );
    }

    /// 真跑一遍 ffmpeg：造一个 2 秒的 FLAC，看能不能转成可用的 MP3。
    /// 依赖本机装 ffmpeg，所以默认跳过，用 `cargo test -- --ignored` 手动验。
    #[test]
    #[ignore]
    fn transcodes_flac_end_to_end() {
        let dir = std::env::temp_dir().join(format!("ferry-flac-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let flac = dir.join("测试.flac");
        let ok = std::process::Command::new(FFMPEG_BIN)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
            ])
            .arg(&flac)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("跳过：本机没有可用的 ffmpeg");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let item = RemoteSong {
            path: flac.clone(),
            local_name: "测试.flac".into(),
            remote_name: "测试.mp3".into(),
            size: std::fs::metadata(&flac).unwrap().len(),
            ext: "mp3".into(), // normalize_extensions 之后就是这个状态
            fingerprint: [0u8; 32],
        };
        let staged = stage(&item, TargetFolder::Music);
        assert!(staged.note.is_none(), "不该降级: {:?}", staged.note);
        assert_eq!(
            staged.path.extension().and_then(|e| e.to_str()),
            Some("mp3")
        );
        let size = std::fs::metadata(&staged.path).unwrap().len();
        assert!(size > 1000, "转出来的 MP3 太小，可能是空文件: {size} 字节");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
