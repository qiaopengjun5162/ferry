//! 传输计划层：决定「这次到底传哪些、每个文件在手表上叫什么名字」。
//!
//! 这一层不碰 MTP，也不画界面，纯逻辑，所以能被单元测试覆盖。它解决的三个坑：
//!   1. 手表上已经有一模一样的歌（文件名和大小都相同）→ 跳过，省时间。
//!   2. 佳明的「幽灵条目」bug：某个文件名一旦在手表上出现过（哪怕后来删掉），
//!      同名再传会被静默丢弃。所以重名必须换一个全新文件名（追加 " (2)"）。
//!   3. 本地记录说传过、但手表上找不到 → 也跳过，除非用户显式要求重传。

use crate::folder::TargetFolder;
use crate::ledger::strip_seq_tag;
use crate::model::{RemoteSong, Song, StoredTrack};
use crate::sent::SentLog;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// 目标目录里已经有同名同大小的文件
    OnWatch,
    /// 手表上别的目录（Music/Podcasts/Audiobooks）已经有这份内容
    OnWatchOther,
    /// 本地记录显示传过（用户可能后来手动删了）
    SentBefore,
}

impl SkipReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::OnWatch => "手表已有",
            Self::OnWatchOther => "其他目录已有",
            Self::SentBefore => "已传过",
        }
    }
}

#[derive(Debug)]
pub struct Plan {
    pub folder: TargetFolder,
    pub send: Vec<RemoteSong>,
    pub skipped: Vec<(String, SkipReason)>,
    /// 与输入 `songs` 一一对应的状态：None = 本次会传，Some = 被跳过及原因。
    /// 用下标而不是名字索引，避免两首同名歌串状态。
    pub status: Vec<Option<SkipReason>>,
}

/// 播客/有声书上传时会写入 ID3 genre 标签，实测文件只变大几个字节；
/// 用这个容差比对，避免下次把同一首歌误判成不同文件、改名重传。
const TAG_SIZE_TOLERANCE: u64 = 1024;

impl Plan {
    pub fn send_bytes(&self) -> u64 {
        self.send.iter().map(|s| s.size).sum()
    }

    pub fn skip_count(&self, reason: SkipReason) -> usize {
        self.skipped.iter().filter(|(_, r)| *r == reason).count()
    }
}

/// 把手表上不允许出现的字符替换掉，并去掉首尾空白/点（FAT 文件系统规则）。
pub fn sanitize_remote_name(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for c in name.chars() {
        let c = match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        };
        cleaned.push(c);
    }
    let trimmed = cleaned.trim().trim_matches('.').trim();
    let base = if trimmed.is_empty() { "track" } else { trimmed };
    clamp_len(base, 120)
}

/// 超过长度上限时截断主干，保留扩展名（有些车机/手表对长文件名不友好）。
fn clamp_len(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_string();
    }
    let p = Path::new(name);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext_part = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    let budget = max.saturating_sub(ext_part.chars().count());
    let cut: String = stem.chars().take(budget).collect();
    // 扩展名本身就比上限还长时 budget 会是 0，光截主干仍然超长——再兜一刀。
    // 这种名字已经不是「歌名+扩展名」了，能保住长度上限就行。
    format!("{cut}{ext_part}").chars().take(max).collect()
}

/// 名字被占用时，依次试 "名字 (2).mp3"、"名字 (3).mp3" ……
pub fn unique_name(name: &str, used: &HashSet<String>) -> String {
    if !used.contains(&name.to_lowercase()) {
        return name.to_string();
    }
    let p = Path::new(name);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext_part = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    for n in 2..10_000u32 {
        let cand = format!("{stem} ({n}){ext_part}");
        if !used.contains(&cand.to_lowercase()) {
            return cand;
        }
    }
    format!("{stem}-{}{ext_part}", uid_suffix())
}

fn uid_suffix() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{nanos:09}")
}

/// 判断本地文件大小是否与手表上的一致。
/// 播客/有声书在上传时会写入 ID3 genre 标签，实测文件只变大几个字节；
/// 这里留 1KB 容差，避免下次把同一首歌误判成不同文件、改名重传。
/// 音乐目录不写标签，仍用精确比对。
fn size_matches(local: u64, on_watch: u64, folder: TargetFolder) -> bool {
    match folder {
        TargetFolder::Music => local == on_watch,
        TargetFolder::Podcasts | TargetFolder::Audiobooks => {
            local.abs_diff(on_watch) <= TAG_SIZE_TOLERANCE
        }
    }
}

/// 生成传输计划。`force` 为真时忽略「已在手表」和「已传过」两种跳过规则，
/// 但仍会为每个文件分配不冲突的新名字，避免撞上佳明的幽灵条目。
///
/// `existing` 是目标目录里现有的文件，`elsewhere` 是手表上另外两个目录的文件。
/// 后者也参与跳过判断：同一份内容已经在 Music 里了，就不该再复制一份进 Podcasts
/// （除非用户显式 force）。
pub fn build_plan(
    folder: TargetFolder,
    songs: &[Song],
    existing: &[StoredTrack],
    elsewhere: &[StoredTrack],
    sent: &SentLog,
    force: bool,
) -> Plan {
    // 手表上现有文件：小写名 -> 大小（佳明文件系统不区分大小写）
    let mut used: HashSet<String> = HashSet::with_capacity(existing.len());
    let mut on_watch: HashMap<String, u64> = HashMap::with_capacity(existing.len());
    for t in existing {
        let key = t.name.to_lowercase();
        used.insert(key.clone());
        on_watch.entry(key).or_insert(t.size);
        // 账本改名后手表上是「晴天-pl000042.mp3」，本地是「晴天.mp3」。
        // 再登记一份剥掉序号的干净名字，这样即使 sent.txt 丢了也能按名+大小认出
        // 「这首已经在表上」，不会白传一遍。
        if let Some(clean) = strip_seq_tag(&t.name) {
            on_watch.entry(clean.to_lowercase()).or_insert(t.size);
        }
    }
    let mut other_watch: HashMap<String, u64> = HashMap::with_capacity(elsewhere.len());
    for t in elsewhere {
        let key = t.name.to_lowercase();
        if !on_watch.contains_key(&key) {
            other_watch.insert(key, t.size);
        }
        if let Some(clean) = strip_seq_tag(&t.name) {
            let clean = clean.to_lowercase();
            if !on_watch.contains_key(&clean) {
                other_watch.entry(clean).or_insert(t.size);
            }
        }
    }

    let mut send = Vec::new();
    let mut skipped = Vec::new();
    // 与 songs 下标一一对应；每首歌要么记为待传（None），要么记为跳过原因。
    let mut status: Vec<Option<SkipReason>> = vec![None; songs.len()];

    for (idx, song) in songs.iter().enumerate() {
        if !force {
            let key = song.name.to_lowercase();
            if on_watch
                .get(&key)
                .is_some_and(|&sz| size_matches(song.size, sz, folder))
            {
                skipped.push((song.name.clone(), SkipReason::OnWatch));
                status[idx] = Some(SkipReason::OnWatch);
                continue;
            }
            if other_watch
                .get(&key)
                .is_some_and(|&sz| size_matches(song.size, sz, folder))
            {
                skipped.push((song.name.clone(), SkipReason::OnWatchOther));
                status[idx] = Some(SkipReason::OnWatchOther);
                continue;
            }
            if sent.contains(&song.fingerprint) {
                skipped.push((song.name.clone(), SkipReason::SentBefore));
                status[idx] = Some(SkipReason::SentBefore);
                continue;
            }
        }

        let base = sanitize_remote_name(&song.name);
        let remote_name = unique_name(&base, &used);
        used.insert(remote_name.to_lowercase());
        send.push(RemoteSong {
            path: song.path.clone(),
            local_name: song.name.clone(),
            remote_name,
            size: song.size,
            ext: song.ext.clone(),
            fingerprint: song.fingerprint,
        });
    }

    Plan {
        folder,
        send,
        skipped,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sent::SentLog;

    fn fp(n: u8) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[0] = n;
        out
    }

    fn song(name: &str, size: u64, seed: u8) -> Song {
        Song {
            path: format!("/tmp/{name}").into(),
            name: name.to_string(),
            size,
            source: "test".into(),
            ext: name.rsplit('.').next().unwrap_or("mp3").to_string(),
            fingerprint: fp(seed),
        }
    }

    fn track(name: &str, size: u64) -> StoredTrack {
        StoredTrack {
            name: name.to_string(),
            size,
        }
    }

    fn empty_sent() -> SentLog {
        let dir =
            std::env::temp_dir().join(format!("gm-plan-{}-{}", std::process::id(), uid_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        SentLog::load(dir.join("sent.txt"))
    }

    #[test]
    fn skips_track_already_on_watch() {
        let songs = vec![song("李志 - 关于郑州的记忆.mp3", 1234, 11)];
        let existing = vec![track("李志 - 关于郑州的记忆.mp3", 1234)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert!(plan.send.is_empty());
        assert_eq!(plan.skipped[0].1, SkipReason::OnWatch);
    }

    #[test]
    fn renames_when_name_taken_but_size_differs() {
        // 同名不同大小：不是同一首歌，必须换名，否则佳明会静默丢弃
        let songs = vec![song("track.mp3", 999, 1)];
        let existing = vec![track("track.mp3", 111)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert_eq!(plan.send.len(), 1);
        assert_eq!(plan.send[0].remote_name, "track (2).mp3");
    }

    #[test]
    fn two_new_songs_with_same_name_get_suffixes() {
        let songs = vec![song("a.mp3", 10, 1), song("a.mp3", 20, 2)];
        let plan = build_plan(
            TargetFolder::Podcasts,
            &songs,
            &[],
            &[],
            &empty_sent(),
            false,
        );
        assert_eq!(plan.send[0].remote_name, "a.mp3");
        assert_eq!(plan.send[1].remote_name, "a (2).mp3");
    }

    #[test]
    fn skips_what_local_log_says_was_sent() {
        let dir = std::env::temp_dir().join(format!("gm-plan2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sent.txt");
        let mut sent = SentLog::load(path.clone());
        sent.add_all([fp(7)].into_iter()).unwrap();
        let songs = vec![song("b.mp3", 10, 7)];
        let plan = build_plan(TargetFolder::Music, &songs, &[], &[], &sent, false);
        assert!(plan.send.is_empty());
        assert_eq!(plan.skipped[0].1, SkipReason::SentBefore);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn force_resends_but_still_avoids_name_clash() {
        let dir = std::env::temp_dir().join(format!("gm-plan3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sent = SentLog::load(dir.join("sent.txt"));
        sent.add_all([fp(3)].into_iter()).unwrap();
        let songs = vec![song("c.mp3", 10, 3)];
        let existing = vec![track("c.mp3", 10)];
        let plan = build_plan(TargetFolder::Music, &songs, &existing, &[], &sent, true);
        assert_eq!(plan.send.len(), 1);
        assert_eq!(plan.send[0].remote_name, "c (2).mp3");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sanitizes_illegal_characters() {
        assert_eq!(sanitize_remote_name("a:b/c\\d*?.mp3"), "a_b_c_d__.mp3");
        assert_eq!(sanitize_remote_name("  .hidden  "), "hidden");
        assert_eq!(sanitize_remote_name("   "), "track");
    }

    #[test]
    fn keeps_chinese_names_intact() {
        assert_eq!(
            sanitize_remote_name("李志 - 关于郑州的记忆.mp3"),
            "李志 - 关于郑州的记忆.mp3"
        );
    }

    #[test]
    fn matching_ignores_case() {
        // 佳明文件系统不区分大小写，大小写不同也算同一首
        let songs = vec![song("Song.MP3", 100, 1)];
        let existing = vec![track("song.mp3", 100)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert!(plan.send.is_empty());
        assert_eq!(plan.skipped[0].1, SkipReason::OnWatch);
    }

    #[test]
    fn skips_when_present_in_another_folder() {
        // 同一份内容已经在 Music 里，就不该再复制进 Podcasts（除非 force）
        let songs = vec![song("x.mp3", 50, 9)];
        let in_music = vec![track("x.mp3", 50)];
        let plan = build_plan(
            TargetFolder::Podcasts,
            &songs,
            &[],
            &in_music,
            &empty_sent(),
            false,
        );
        assert!(plan.send.is_empty());
        assert_eq!(plan.skipped[0].1, SkipReason::OnWatchOther);

        // force 时允许放进另一个目录（用户明确要）
        let forced = build_plan(
            TargetFolder::Podcasts,
            &songs,
            &[],
            &in_music,
            &empty_sent(),
            true,
        );
        assert_eq!(forced.send.len(), 1);
    }

    #[test]
    fn tagged_size_difference_still_counts_as_same_track() {
        // 播客文件打 genre 标签后变大几百字节，下次不该被当成不同歌重传
        let songs = vec![song("英语播客.mp3", 1_000_000, 5)];
        let existing = vec![track("英语播客.mp3", 1_000_400)]; // 打了标签，大 400 字节
        let podcast = build_plan(
            TargetFolder::Podcasts,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert!(podcast.send.is_empty(), "播客目录应容差跳过");
        assert_eq!(podcast.skipped[0].1, SkipReason::OnWatch);

        // 音乐目录不写标签，差 400 字节就是不同的歌，必须换名重传
        let music = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert_eq!(music.send.len(), 1, "音乐目录仍精确比对");
        assert_eq!(music.send[0].remote_name, "英语播客 (2).mp3");
    }

    #[test]
    fn status_is_indexed_to_songs_not_names() {
        // 两首同名歌：第一首大小匹配手表（应跳过），第二首不匹配（应待传）。
        // status 必须按下标区分，不能按名字把它们混成同一状态。
        let songs = vec![song("同名.mp3", 100, 1), song("同名.mp3", 200, 2)];
        let existing = vec![track("同名.mp3", 100)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert_eq!(plan.status.len(), 2);
        assert_eq!(plan.status[0], Some(SkipReason::OnWatch), "第一首应跳过");
        assert_eq!(plan.status[1], None, "第二首同名但大小不同，应待传");
        assert_eq!(plan.send.len(), 1);
        assert_eq!(plan.send[0].fingerprint, fp(2));
    }

    #[test]
    fn matches_ledger_renamed_track_on_watch() {
        // 账本把名字改成了「晴天-pl000042.mp3」，本地还是「晴天.mp3」。
        // 大小一致就该认出是同一首，不再重传（哪怕 sent.txt 丢了）。
        let songs = vec![song("晴天.mp3", 4_000_000, 1)];
        let existing = vec![track("晴天-pl000042.mp3", 4_000_000)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &[],
            &empty_sent(),
            false,
        );
        assert!(plan.send.is_empty(), "剥掉序号后应认出已在手表上");
        assert_eq!(plan.skipped[0].1, SkipReason::OnWatch);

        // 大小不同就是另一份内容，仍要传（用新名字，避开幽灵条目）
        let other = vec![track("晴天-pl000042.mp3", 5_000_000)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &other,
            &[],
            &empty_sent(),
            false,
        );
        assert_eq!(plan.send.len(), 1);
    }

    #[test]
    fn long_names_truncate_but_keep_extension() {
        let long = format!("{}.mp3", "很长的名字".repeat(40));
        let out = sanitize_remote_name(&long);
        assert!(
            out.chars().count() <= 120,
            "实际 {} 字",
            out.chars().count()
        );
        assert!(out.ends_with(".mp3"), "扩展名要保住: {out}");
    }

    /// 扩展名比上限还长时，光截主干会剩下一串「扩展名」继续超长——
    /// 这种情况得靠兜底那一刀。
    #[test]
    fn 超长扩展名也不会超过长度上限() {
        let out = sanitize_remote_name(&format!("a.{}", "x".repeat(200)));
        assert_eq!(out.chars().count(), 120, "实际 {out}");
    }

    #[test]
    fn 跳过原因的中文标签() {
        assert_eq!(SkipReason::OnWatch.label(), "手表已有");
        assert_eq!(SkipReason::OnWatchOther.label(), "其他目录已有");
        assert_eq!(SkipReason::SentBefore.label(), "已传过");
    }

    #[test]
    fn 统计待传字节和各类跳过条数() {
        let songs = vec![
            song("new1.mp3", 100, 1),
            song("new2.mp3", 200, 2),
            song("on-watch.mp3", 300, 3),
            song("elsewhere.mp3", 400, 4),
        ];
        let existing = vec![track("on-watch.mp3", 300)];
        let elsewhere = vec![track("elsewhere.mp3", 400)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &elsewhere,
            &empty_sent(),
            false,
        );
        assert_eq!(plan.send_bytes(), 300);
        assert_eq!(plan.skip_count(SkipReason::OnWatch), 1);
        assert_eq!(plan.skip_count(SkipReason::OnWatchOther), 1);
        assert_eq!(plan.skip_count(SkipReason::SentBefore), 0);
    }

    /// 播客/有声书的 1KB 容差是闭区间：正好 1024 字节还认，1025 就不认了。
    #[test]
    fn 播客的标签容差是1024字节() {
        for (delta, should_skip) in [(1024u64, true), (1025, false)] {
            let songs = vec![song("英语播客.mp3", 1_000_000, 5)];
            let existing = vec![track("英语播客.mp3", 1_000_000 + delta)];
            let plan = build_plan(
                TargetFolder::Podcasts,
                &songs,
                &existing,
                &[],
                &empty_sent(),
                false,
            );
            assert_eq!(plan.send.is_empty(), should_skip, "差 {delta} 字节");
        }
    }

    #[test]
    fn 控制字符也要换成下划线() {
        assert_eq!(sanitize_remote_name("a\u{1}b"), "a_b");
        assert_eq!(sanitize_remote_name("a\u{1f}b"), "a_b");
    }

    /// 一万个候选全被占了才用时间戳后缀。纳秒补到 9 位，所以后缀长度固定。
    #[test]
    fn 撞满一万个候选时退回时间戳后缀() {
        let mut used = HashSet::new();
        used.insert("a.mp3".to_string());
        for n in 2..10_000u32 {
            used.insert(format!("a ({n}).mp3").to_lowercase());
        }
        let name = unique_name("a.mp3", &used);
        let suffix = name
            .strip_prefix("a-")
            .and_then(|s| s.strip_suffix(".mp3"))
            .unwrap_or_else(|| panic!("形状不对：{name}"));
        assert_eq!(suffix.len(), 9, "纳秒要补到 9 位：{name}");
        assert!(suffix.chars().all(|c| c.is_ascii_digit()), "{name}");
    }

    /// 目标目录里那份是「改名后的旧版本」（大小不同 → 不是同一份内容），
    /// 别的目录里那份才是同名同大小。这时不能因为「别的目录里有」就跳过——
    /// 用户要传的这份在目标目录里根本没有。on_watch 的干净名字只管目标目录。
    #[test]
    fn 目标目录的旧版本不挡住别的目录里的新版本() {
        let songs = vec![song("晴天.mp3", 4_000_000, 1)];
        let existing = vec![track("晴天-pl000001.mp3", 5_000_000)];
        let elsewhere = vec![track("晴天-pl000002.mp3", 4_000_000)];
        let plan = build_plan(
            TargetFolder::Music,
            &songs,
            &existing,
            &elsewhere,
            &empty_sent(),
            false,
        );
        assert_eq!(plan.send.len(), 1, "别被另一目录的同名副本挡下来");
    }
}
