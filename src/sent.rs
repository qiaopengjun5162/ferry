//! 已传记录：把"传过哪些歌"以内容指纹的形式存到本地，作为判断"是否已传"的依据。
//! 用内容指纹而不是文件大小 —— 两首不同的歌大小恰好相同也不会误判。
//! 存成纯文本（每行一个十六进制指纹），不引入额外依赖。

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct SentLog {
    path: PathBuf,
    /// 每首歌的 SHA-256（32 字节）
    fingerprints: HashSet<[u8; 32]>,
    /// 上次 load 时遇到的坏行数量（格式不对、已忽略）
    bad_lines: usize,
}

impl SentLog {
    pub fn load(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let (fingerprints, bad_lines) = parse_fingerprints(&text);
        if let Some(msg) = bad_line_warning(&path, bad_lines) {
            eprintln!("{msg}");
        }
        Self {
            path,
            fingerprints,
            bad_lines,
        }
    }

    /// 上次加载时忽略的坏行数，供调用方展示（正常为 0）。
    pub fn bad_lines(&self) -> usize {
        self.bad_lines
    }

    pub fn contains(&self, fp: &[u8; 32]) -> bool {
        self.fingerprints.contains(fp)
    }

    pub fn len(&self) -> usize {
        self.fingerprints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fingerprints.is_empty()
    }

    /// 追加一批指纹并立即落盘
    pub fn add_all(&mut self, fps: impl Iterator<Item = [u8; 32]>) -> Result<()> {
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
        let mut body: Vec<String> = self.fingerprints.iter().map(hex::encode).collect();
        body.sort();
        let mut text = body.join("\n");
        text.push('\n');

        // 原子写：先写同目录的临时文件，刷盘后再 rename 覆盖。
        // 直接 std::fs::write 是 truncate + 写，进程崩溃在中间会留下半截文件。
        let tmp = self
            .path
            .with_extension(format!("tmp-{}", std::process::id()));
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

/// 坏行提示的文案。没有坏行时返回 None——「要不要提示」和「提示什么」分开，
/// 才能脱离 stdout 测：一行 `eprintln!` 的守卫改了，测试是看不见的。
fn bad_line_warning(path: &Path, bad: usize) -> Option<String> {
    if bad == 0 {
        return None;
    }
    Some(format!(
        "提示：已传记录 {} 有 {bad} 行格式不对，已忽略（不影响其他记录）",
        path.display()
    ))
}

/// 从文本解析指纹，返回（有效指纹集合，被忽略的旧格式/坏行数量）。
///
/// 只有 64 位十六进制（32 字节 SHA-256）才是有效指纹。旧版存的是 u64 采样哈希
/// （≤16 字符），算法不可复现、无法映射到新指纹，一律视为过期记录忽略掉——
/// 代价是升级后重传一轮，换来长期稳定。
fn parse_fingerprints(text: &str) -> (HashSet<[u8; 32]>, usize) {
    let mut set = HashSet::new();
    let mut bad = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        match hex::decode(t) {
            Ok(bytes) if bytes.len() == 32 => {
                let mut fp = [0u8; 32];
                fp.copy_from_slice(&bytes);
                set.insert(fp);
            }
            _ => bad += 1,
        }
    }
    (set, bad)
}

/// 生成一串测试用的假指纹（32 字节）
#[cfg(test)]
fn fp(n: u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0] = n;
    out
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
        assert!(!log.contains(&fp(0xab)));
        log.add_all([fp(0xab), fp(0x12)].into_iter()).unwrap();
        assert!(log.contains(&fp(0xab)));

        let reloaded = SentLog::load(path);
        assert!(reloaded.contains(&fp(0xab)));
        assert!(reloaded.contains(&fp(0x12)));
        assert_eq!(reloaded.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bad_lines_are_counted_not_silently_dropped() {
        let good = hex::encode(fp(0x11));
        let legacy = "abcd"; // 旧版 u64 采样哈希
        let (set, bad) = parse_fingerprints(&format!("{good}\nnot-hex!\n\n{legacy}\n"));
        assert_eq!(bad, 2, "非法行 + 旧格式行共 2 行被忽略");
        assert!(set.contains(&fp(0x11)));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn save_is_atomic_no_temp_leftover() {
        let dir = std::env::temp_dir().join(format!("gm-sent-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sent.txt");
        let mut log = SentLog::load(path.clone());
        log.add_all([fp(1), fp(2), fp(3)].into_iter()).unwrap();

        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        assert!(!tmp.exists(), "rename 后不应残留临时文件");
        assert!(SentLog::load(path).contains(&fp(2)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn 新记录是空的() {
        let dir = std::env::temp_dir().join(format!("gm-sent-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = SentLog::load(dir.join("sent.txt"));
        assert_eq!(log.len(), 0);
        assert!(log.is_empty());
        assert!(!log.contains(&fp(1)));
        assert_eq!(log.bad_lines(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn 坏行提示只在真的坏行时给出() {
        let p = Path::new("/tmp/sent.txt");
        assert!(bad_line_warning(p, 0).is_none(), "0 行不该吓人");
        let msg = bad_line_warning(p, 2).unwrap();
        assert!(msg.contains("2 行"), "{msg}");
        assert!(msg.contains("/tmp/sent.txt"), "要说是哪个文件：{msg}");
    }

    /// 加载完之后 bad_lines() 要如实报出被忽略的行数——调用方靠它提醒用户。
    #[test]
    fn 加载后能报出忽略了多少坏行() {
        let dir = std::env::temp_dir().join(format!("gm-sent-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sent.txt");
        std::fs::write(
            &path,
            format!("{}\nnot-hex!\nabcd\n", hex::encode(fp(0x11))),
        )
        .unwrap();
        let log = SentLog::load(path.clone());
        assert_eq!(log.bad_lines(), 2, "一行乱码 + 一行旧格式");
        assert!(log.contains(&fp(0x11)), "好行照样认");
        assert_eq!(log.len(), 1);
        assert!(!log.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn 默认路径在配置目录下的sent点txt() {
        let p = SentLog::default_path(Path::new("/home/me"));
        assert_eq!(p, Path::new("/home/me/.ferry/sent.txt"));
    }
}
