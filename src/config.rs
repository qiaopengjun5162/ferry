//! 配置：家目录、扫描根目录、忽略规则。全部运行时决定，不写死任何用户路径。

use std::env;
use std::path::PathBuf;

/// 递归时跳过的目录名（程序依赖、缓存、版本库、应用内部资源）
const SKIP_DIRS: &[&str] = &[
    "Library",
    "node_modules",
    "target",
    ".git",
    ".Trash",
    ".cache",
    ".gvm",
    ".cargo",
    ".rustup",
    ".npm",
    ".pnpm-store",
    ".bun",
    ".cursor",
    ".vscode",
    ".codegeex",
    ".hermes",
    ".workbuddy",
    "pkg",
    "mod",
    "testdata",
    "site-packages",
    ".venv",
    "venv",
    "dist",
    "build",
    "DerivedData",
    "Caches",
    "Code",
    "go",
    "neutts_samples",
    "samples",
];

/// 会被扫描的音频扩展名。
///
/// 分两类：
/// - **佳明能直接播**：mp3 / m4a / wav / aac / ogg / wma —— 原样传。
/// - **佳明播不了**：flac / opus / aiff / ape / wv —— 上传前用 ffmpeg 自动转成
///   192kbps MP3（见 `tag::needs_transcode`），这样无损曲库也能进表。
pub const AUDIO_EXTS: &[&str] = &[
    "mp3", "m4a", "wav", "aac", "ogg", "wma", "flac", "opus", "aiff", "aif", "ape", "wv",
];

/// 小于这个大小的多半是测试片段/提示音，不传
pub const MIN_MUSIC_SIZE: u64 = 500 * 1024;

/// 本地状态目录名（已传记录等都放在家目录下这个文件夹里）
pub const APP_DIR_NAME: &str = ".ferry";

/// 写 ID3 标签用的外部命令名；缺失时降级为原文件传输
pub const FFMPEG_BIN: &str = "ffmpeg";

#[derive(Clone, Debug)]
pub struct Config {
    /// 当前用户家目录（运行时获取，不再写死）
    pub home: PathBuf,
    /// 要扫描的根目录，默认是家目录，可被命令行覆盖
    pub roots: Vec<PathBuf>,
    pub skip_dirs: Vec<String>,
    pub min_size: u64,
}

impl Config {
    /// 从环境变量 HOME 构造默认配置。
    /// 命令行用 `--dir` 指定了目录时，**只扫这些目录**（否则会把整个家目录
    /// 又扫一遍，`--dir ~/Podcasts` 这种用法会意外传走一屋子歌）。
    pub fn discover(extra_roots: Vec<PathBuf>) -> Self {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::with_home(home, extra_roots)
    }

    /// 家目录由调用方给。这样测试不用动环境变量（Rust 2024 里改 env 是 unsafe，
    /// 而且并行跑测试时几个测试抢同一份环境变量，结果看运气）。
    fn with_home(home: PathBuf, extra_roots: Vec<PathBuf>) -> Self {
        let mut roots: Vec<PathBuf> = Vec::new();
        if extra_roots.is_empty() {
            roots.push(home.clone());
        } else {
            for r in extra_roots {
                if !roots.contains(&r) {
                    roots.push(r);
                }
            }
        }
        Self {
            home,
            roots,
            skip_dirs: SKIP_DIRS.iter().map(|s| s.to_string()).collect(),
            min_size: MIN_MUSIC_SIZE,
        }
    }

    pub fn should_skip(&self, name: &str) -> bool {
        name.starts_with('.') || self.skip_dirs.iter().any(|s| s.eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 不指定目录时只扫家目录() {
        let cfg = Config::with_home(PathBuf::from("/Users/me"), Vec::new());
        assert_eq!(cfg.home, PathBuf::from("/Users/me"));
        assert_eq!(cfg.roots, vec![PathBuf::from("/Users/me")]);
        assert_eq!(cfg.min_size, 500 * 1024, "小于 500KB 的不传");
    }

    /// 指定了目录就**只**扫这些目录，绝不把家目录也塞进去。
    /// `--dir ~/Podcasts` 不该把一屋子歌都传走。
    #[test]
    fn 指定目录只扫指定的那些() {
        let cfg = Config::with_home(
            PathBuf::from("/Users/me"),
            vec![PathBuf::from("/Users/me/Podcasts")],
        );
        assert_eq!(cfg.roots, vec![PathBuf::from("/Users/me/Podcasts")]);
    }

    #[test]
    fn 重复的目录只扫一次() {
        let cfg = Config::with_home(
            PathBuf::from("/Users/me"),
            vec![
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/a"),
            ],
        );
        assert_eq!(cfg.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
    }

    #[test]
    fn 点开头的和依赖目录都跳过() {
        let cfg = Config::with_home(PathBuf::from("/Users/me"), Vec::new());
        // 点开头的一律跳过（.git / .cache / 自己的 .ferry）
        for name in [".git", ".hidden", ".Trash", ".ferry"] {
            assert!(cfg.should_skip(name), "{name}");
        }
        // 默认忽略表里的目录，不分大小写
        for name in ["node_modules", "NODE_MODULES", "target", "Library"] {
            assert!(cfg.should_skip(name), "{name}");
        }
        // 正常的音乐目录照常扫
        for name in ["Music", "Podcasts", "我的音乐", "Audiobooks"] {
            assert!(!cfg.should_skip(name), "{name}");
        }
    }
}
