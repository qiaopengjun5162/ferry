//! 扫描本地音乐 + 内容指纹去重。这一层是纯逻辑，不碰 MTP，方便单元测试。

use crate::config::{AUDIO_EXTS, Config};
use crate::model::Song;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const BUF_SIZE: usize = 64 * 1024;

/// 计算文件内容指纹：整首文件的 SHA-256（流式读取，不全量载入内存）。
///
/// 用 SHA-256 而不是 Rust 的 DefaultHasher，是因为指纹要长期存进 sent.txt：
/// DefaultHasher 的算法不承诺跨编译器版本稳定，升级 Rust 后旧指纹会全部失配、
/// 导致大批歌被误判成新歌重传。SHA-256 是固定标准，永不改变，且可用于逐字节校验。
pub fn content_fingerprint(path: &Path) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BUF_SIZE];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Some(out)
}

fn is_audio(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if AUDIO_EXTS.iter().any(|a| *a == ext) {
        Some(ext)
    } else {
        None
    }
}

fn source_of(path: &Path, home: &Path) -> String {
    path.strip_prefix(home)
        .ok()
        .and_then(|p| p.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_else(|| "其他".to_string())
}

/// 递归扫描一个根目录，收集符合要求的音乐文件。
pub fn walk_dir(dir: &Path, cfg: &Config, out: &mut Vec<Song>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            if cfg.should_skip(&name) {
                continue;
            }
            walk_dir(&p, cfg, out);
        } else if let Some(ext) = is_audio(&p) {
            let size = match std::fs::metadata(&p).map(|m| m.len()) {
                Ok(s) => s,
                Err(_) => continue,
            };
            if size < cfg.min_size {
                continue;
            }
            let fp = match content_fingerprint(&p) {
                Some(fp) => fp,
                None => continue,
            };
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let source = source_of(&p, &cfg.home);
            out.push(Song {
                path: p,
                name,
                size,
                source,
                ext,
                // 先用大小占位，去重阶段统一精算（见 scan_songs 里的说明）
                fingerprint: fp,
            });
        }
    }
}

/// 名字是否以数字编号开头，如 "15 在那遥远的地方.mp3"。去重时优先淘汰这种。
fn has_number_prefix(name: &str) -> bool {
    name.trim_start()
        .chars()
        .next()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false)
}

/// 按内容指纹去重：同一首歌存了好几份（哪怕文件名不同）只保留一份。
/// 返回（去重后的列表，被去掉的数量）。
pub fn dedup_by_content(songs: Vec<Song>) -> (Vec<Song>, usize) {
    let mut groups: HashMap<[u8; 32], Vec<Song>> = HashMap::new();
    for s in songs {
        groups.entry(s.fingerprint).or_default().push(s);
    }

    let mut kept = Vec::with_capacity(groups.len());
    let mut removed = 0usize;
    for (_, mut members) in groups {
        if members.len() == 1 {
            // 只有一首，直接收下。（原来 pop().unwrap()，虽然前面判过长度不会炸，
            // 但这类「靠上面判过」的 unwrap 正是让全库禁 unwrap 变成一句空话的原因。）
            kept.append(&mut members);
            continue;
        }
        // 保留规则：优先不带数字前缀 -> 名字短 -> 路径短
        members.sort_by(|a, b| {
            has_number_prefix(&a.name)
                .cmp(&has_number_prefix(&b.name))
                .then_with(|| a.name.len().cmp(&b.name.len()))
                .then_with(|| a.path.as_os_str().len().cmp(&b.path.as_os_str().len()))
        });
        kept.push(members.remove(0));
        removed += members.len();
    }
    kept.sort_by(|a, b| a.name.cmp(&b.name));
    (kept, removed)
}

/// 扫描配置中所有根目录，去重后返回（歌曲列表，去掉的重复数）。
pub fn scan_songs(cfg: &Config) -> (Vec<Song>, usize) {
    let mut songs = Vec::new();
    for root in &cfg.roots {
        walk_dir(root, cfg, &mut songs);
    }
    dedup_by_content(songs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp_song(dir: &Path, name: &str, content: &[u8]) -> Song {
        let p = dir.join(name);
        let mut f = File::create(&p).unwrap();
        f.write_all(content).unwrap();
        let fp = content_fingerprint(&p).unwrap();
        Song {
            path: p,
            name: name.to_string(),
            size: content.len() as u64,
            source: "test".to_string(),
            ext: "mp3".to_string(),
            fingerprint: fp,
        }
    }

    #[test]
    fn same_content_different_name_is_deduped() {
        let dir = std::env::temp_dir().join(format!("gm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = vec![7u8; MIN_TEST_SIZE];
        let a = tmp_song(&dir, "15 在那遥远的地方.mp3", &data);
        let b = tmp_song(&dir, "在那遥远的地方.mp3", &data);
        assert_eq!(a.fingerprint, b.fingerprint, "相同内容应有相同指纹");

        let (kept, removed) = dedup_by_content(vec![a, b]);
        assert_eq!(kept.len(), 1);
        assert_eq!(removed, 1);
        assert_eq!(kept[0].name, "在那遥远的地方.mp3", "应保留干净名字");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn different_content_is_not_deduped() {
        let dir = std::env::temp_dir().join(format!("gm-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = tmp_song(&dir, "a.mp3", &vec![1u8; MIN_TEST_SIZE]);
        let b = tmp_song(&dir, "b.mp3", &vec![2u8; MIN_TEST_SIZE]);
        assert_ne!(a.fingerprint, b.fingerprint);
        let (kept, removed) = dedup_by_content(vec![a, b]);
        assert_eq!(kept.len(), 2);
        assert_eq!(removed, 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fingerprint_is_stable_and_sensitive() {
        // 指纹必须是确定性的（同内容反复算都一样），且对 1 个字节的变化敏感。
        // 这两点是"能长期记住一首歌 + 将来读回校验"的基础。
        let dir = std::env::temp_dir().join(format!("gm-test-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = vec![0u8; MIN_TEST_SIZE];
        let p = dir.join("x.mp3");
        std::fs::write(&p, &data).unwrap();
        let h1 = content_fingerprint(&p).unwrap();
        let h2 = content_fingerprint(&p).unwrap();
        assert_eq!(h1, h2, "同内容反复计算必须一致");
        assert_eq!(h1.len(), 32, "SHA-256 应为 32 字节");

        data[100] = 1; // 只改 1 个字节
        std::fs::write(&p, &data).unwrap();
        let h3 = content_fingerprint(&p).unwrap();
        assert_ne!(h1, h3, "改 1 字节指纹就该变");
        std::fs::remove_dir_all(&dir).ok();
    }

    const MIN_TEST_SIZE: usize = 200 * 1024;
}
