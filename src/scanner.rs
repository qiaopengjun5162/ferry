//! 扫描本地音乐 + 内容指纹去重。这一层是纯逻辑，不碰 MTP，方便单元测试。

use crate::config::{AUDIO_EXTS, Config};
use crate::model::Song;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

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
    let mut seen = HashSet::new();
    walk_inner(dir, cfg, out, &mut seen);
}

fn walk_inner(dir: &Path, cfg: &Config, out: &mut Vec<Song>, seen: &mut HashSet<PathBuf>) {
    // 软链接可以把目录连成环（`~/Music/backup -> ~/Music`），一路跟下去会栈溢出。
    // 走过的目录按规范化路径记一笔，同一个目录只进一次；规范化失败就按原路径算。
    let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !seen.insert(canon) {
        return;
    }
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
            walk_inner(&p, cfg, out, seen);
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
    // 收尾按名字排，名字相同的再按路径排：groups 是 HashMap，遍历顺序本身不承诺
    // 稳定，只按名字排的话两个同名文件的先后会随着进程变化。
    kept.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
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

    // ---------------------------------------------------------- 目录扫描

    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn tmp(tag: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gm-scan-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cfg_at(home: &Path, min_size: u64) -> Config {
        Config {
            home: home.to_path_buf(),
            roots: vec![home.to_path_buf()],
            skip_dirs: vec!["node_modules".to_string(), "Library".to_string()],
            min_size,
        }
    }

    fn write_file(p: &Path, content: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn song_at(path: &str, name: &str, seed: u8) -> Song {
        let mut fp = [0u8; 32];
        fp[0] = seed;
        Song {
            path: path.into(),
            name: name.to_string(),
            size: 8,
            source: "t".into(),
            ext: "mp3".into(),
            fingerprint: fp,
        }
    }

    #[test]
    fn 只认音频扩展名且不分大小写() {
        assert_eq!(is_audio(Path::new("/m/a.MP3")), Some("mp3".to_string()));
        assert_eq!(is_audio(Path::new("/m/b.Flac")), Some("flac".to_string()));
        assert_eq!(is_audio(Path::new("/m/c.txt")), None);
        assert_eq!(is_audio(Path::new("/m/noext")), None);
    }

    #[test]
    fn 歌的来路取家目录下的第一层() {
        let home = Path::new("/Users/me");
        assert_eq!(source_of(Path::new("/Users/me/Music/x.mp3"), home), "Music");
        assert_eq!(
            source_of(Path::new("/Users/me/Music/2024/x.mp3"), home),
            "Music"
        );
        assert_eq!(source_of(Path::new("/Volumes/other/x.mp3"), home), "其他");
    }

    #[test]
    fn 扫描跳过隐藏目录_依赖目录_小文件和非音频() {
        let root = tmp("walk");
        write_file(&root.join("big.mp3"), &[1u8; 8]);
        write_file(&root.join("small.mp3"), &[1u8; 3]);
        write_file(&root.join("readme.txt"), b"hello");
        write_file(&root.join("sub/nested.FLAC"), &[2u8; 8]);
        write_file(&root.join(".hidden/in-hidden.mp3"), &[3u8; 8]);
        write_file(&root.join("node_modules/dep.mp3"), &[4u8; 8]);

        let mut songs = Vec::new();
        walk_dir(&root, &cfg_at(&root, 4), &mut songs);

        let mut names: Vec<&str> = songs.iter().map(|s| s.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["big.mp3", "nested.FLAC"], "只留音频，且够大");
        let nested = songs.iter().find(|s| s.name == "nested.FLAC").unwrap();
        assert_eq!(nested.ext, "flac", "扩展名归一成小写");
        assert_eq!(nested.source, "sub", "来路是家目录下的第一层");
        assert_eq!(nested.size, 8);
        std::fs::remove_dir_all(&root).ok();
    }

    /// 最小大小是闭区间：正好等于就传，少一字节就不传。
    #[test]
    fn 最小大小是闭区间() {
        let root = tmp("min");
        write_file(&root.join("exact.mp3"), &[1u8; 4]);
        write_file(&root.join("one-less.mp3"), &[1u8; 3]);
        let mut songs = Vec::new();
        walk_dir(&root, &cfg_at(&root, 4), &mut songs);
        assert_eq!(songs.len(), 1, "{songs:?}");
        assert_eq!(songs[0].name, "exact.mp3");
        std::fs::remove_dir_all(&root).ok();
    }

    /// 软链接可以把目录连成环（`~/Music/backup -> ~/Music`），一路跟下去会栈溢出。
    #[cfg(unix)]
    #[test]
    fn 软链接成环不会无限递归() {
        let root = tmp("loop");
        write_file(&root.join("real/song.mp3"), &[1u8; 8]);
        std::os::unix::fs::symlink(root.join("real"), root.join("real/back")).unwrap();

        let mut songs = Vec::new();
        walk_dir(&root, &cfg_at(&root, 4), &mut songs);
        assert_eq!(songs.len(), 1, "绕回来的同一首不能算两遍：{songs:?}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn 多个根目录一起扫并跨目录去重() {
        let root1 = tmp("roots-a");
        let root2 = tmp("roots-b");
        let data = vec![9u8; 8];
        write_file(&root1.join("song.mp3"), &data);
        write_file(&root2.join("copy.mp3"), &data);

        let cfg = Config {
            home: root1.clone(),
            roots: vec![root1.clone(), root2.clone()],
            skip_dirs: Vec::new(),
            min_size: 4,
        };
        let (songs, removed) = scan_songs(&cfg);
        assert_eq!(songs.len(), 1, "同内容跨目录只留一份");
        assert_eq!(removed, 1);
        std::fs::remove_dir_all(&root1).ok();
        std::fs::remove_dir_all(&root2).ok();
    }

    // -------------------------------------------------------------- 去重

    /// 数字前缀那条名字更短，光比长度会挑错；要数字前缀这一条判据说了算。
    #[test]
    fn 同名副本里保留不带数字编号的那份() {
        let numbered = song_at("/x/1 a.mp3", "1 a.mp3", 42);
        let clean = song_at("/x/bbbbbb.mp3", "bbbbbb.mp3", 42);
        assert_eq!(numbered.fingerprint, clean.fingerprint);

        let (kept, removed) = dedup_by_content(vec![numbered, clean]);
        assert_eq!(removed, 1);
        assert_eq!(kept[0].name, "bbbbbb.mp3", "带编号的那份该被淘汰");
    }

    /// groups 是 HashMap，遍历顺序不承诺稳定；最后只剩「按名字」一道排序时，
    /// 两个同名的不同文件谁先谁后会随进程变化。
    #[test]
    fn 同名的不同内容按路径定序() {
        let x = song_at("/x/a.mp3", "a.mp3", 1);
        let y = song_at("/y/a.mp3", "a.mp3", 2);
        let (kept, removed) = dedup_by_content(vec![y, x]);
        assert_eq!(removed, 0, "内容不同，谁都不该被去掉");
        let paths: Vec<String> = kept
            .iter()
            .map(|s| s.path.to_string_lossy().to_string())
            .collect();
        assert_eq!(paths, ["/x/a.mp3", "/y/a.mp3"]);
    }
}
