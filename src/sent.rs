//! 已传记录：把"传过哪些歌"以内容指纹的形式存到本地，作为判断"是否已传"的依据。
//! 用内容指纹而不是文件大小 —— 两首不同的歌大小恰好相同也不会误判。
//! 存成纯文本（每行一个十六进制指纹），不引入额外依赖。

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct SentLog {
    path: PathBuf,
    fingerprints: HashSet<u64>,
}

impl SentLog {
    pub fn load(path: PathBuf) -> Self {
        let fingerprints = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| u64::from_str_radix(l.trim(), 16).ok())
            .collect();
        Self { path, fingerprints }
    }

    pub fn contains(&self, fp: u64) -> bool {
        self.fingerprints.contains(&fp)
    }

    pub fn len(&self) -> usize {
        self.fingerprints.len()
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
            std::fs::create_dir_all(parent).ok();
        }
        let mut body: Vec<String> = self.fingerprints.iter().map(|fp| format!("{fp:x}")).collect();
        body.sort();
        let mut text = body.join("\n");
        text.push('\n');
        std::fs::write(&self.path, text)
            .with_context(|| format!("写入已传记录失败: {}", self.path.display()))?;
        Ok(())
    }

    /// 存到用户配置目录下的固定文件名
    pub fn default_path(home: &Path) -> PathBuf {
        home.join(".garmin-music").join("sent.txt")
    }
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
}
