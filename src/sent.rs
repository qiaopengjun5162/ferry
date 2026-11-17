//! 已传记录：把"传过哪些歌"以内容指纹的形式存到本地，作为判断"是否已传"的依据。
//! 用内容指纹而不是文件大小 —— 两首不同的歌大小恰好相同也不会误判。
//! 存成纯文本（每行一个十六进制指纹），不引入额外依赖。

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct SentLog {
    path: PathBuf,
    fingerprints: HashSet<u64>,
    /// 上次 load 时遇到的坏行数量（格式不对、已忽略）
    bad_lines: usize,
}

impl SentLog {
    pub fn load(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let (fingerprints, bad_lines) = parse_fingerprints(&text);
        if bad_lines > 0 {
            eprintln!(
                "提示：已传记录 {} 有 {bad_lines} 行格式不对，已忽略（不影响其他记录）",
                path.display()
            );
        }
        Self { path, fingerprints, bad_lines }
    }

    /// 上次加载时忽略的坏行数，供调用方展示（正常为 0）。
    pub fn bad_lines(&self) -> usize {
        self.bad_lines
    }

    pub fn contains(&self, fp: u64) -> bool {
        self.fingerprints.contains(&fp)
    }

    pub fn len(&self) -> usize {
        self.fingerprints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fingerprints.is_empty()
    }

    /// 追加一批指纹并立即落盘
    pub fn add_all(&mut self, fps: impl Iterator<Item = u64>) -> Result<()> {
        let mut added = false;
        for fp in fps {
            added |= self.fingerprints.insert(fp);
        }
        if added {
            self.save()?;
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建记录目录失败: {}", parent.display()))?;
        }
        let mut body: Vec<String> = self.fingerprints.iter().map(|fp| format!("{fp:x}")).collect();
        body.sort();
        let mut text = body.join("\n");
        text.push('\n');

        // 原子写：先写同目录的临时文件，刷盘后再 rename 覆盖。
        // 直接 std::fs::write 是 truncate + 写，进程崩溃在中间会留下半截文件。
        let tmp = self.path.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&tmp, &text)
            .with_context(|| format!("写入临时记录失败: {}", tmp.display()))?;
        // 尽力刷盘；不支持 fsync 的平台忽略即可，rename 的原子性仍然有效。
        if let Ok(f) = std::fs::File::open(&tmp) {
            let _ = f.sync_all();
        }
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("原子替换已传记录失败: {}", self.path.display()))?;
        Ok(())
    }

    /// 存到用户配置目录下的固定文件名
    pub fn default_path(home: &Path) -> PathBuf {
        home.join(crate::config::APP_DIR_NAME).join("sent.txt")
    }
}

/// 从文本解析指纹，返回（有效指纹集合，被忽略的坏行数）。空行不算坏行。
fn parse_fingerprints(text: &str) -> (HashSet<u64>, usize) {
    let mut set = HashSet::new();
    let mut bad = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        match u64::from_str_radix(t, 16) {
            Ok(v) => {
                set.insert(v);
            }
            Err(_) => bad += 1,
        }
    }
    (set, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_reloads() {
        let dir = std::env::temp_dir().join(format!("gm-sent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sent.txt");
        let mut log = SentLog::load(path.clone());
        assert!(!log.contains(0xabcd));
        log.add_all([0xabcd, 0x1234].into_iter()).unwrap();
        assert!(log.contains(0xabcd));

        let reloaded = SentLog::load(path);
        assert!(reloaded.contains(0xabcd));
        assert!(reloaded.contains(0x1234));
        assert_eq!(reloaded.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bad_lines_are_counted_not_silently_dropped() {
        let (set, bad) = parse_fingerprints("abcd\nnot-hex\n\n1234\nxyz\n");
        assert_eq!(bad, 2, "两行非法内容应被计数");
        assert!(set.contains(&0xabcd));
        assert!(set.contains(&0x1234));
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn save_is_atomic_no_temp_leftover() {
        let dir = std::env::temp_dir().join(format!("gm-sent-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sent.txt");
        let mut log = SentLog::load(path.clone());
        log.add_all([1u64, 2, 3].into_iter()).unwrap();

        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        assert!(!tmp.exists(), "rename 后不应残留临时文件");
        assert!(SentLog::load(path).contains(2));
        std::fs::remove_dir_all(&dir).ok();
    }
}
