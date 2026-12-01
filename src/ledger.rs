//! 文件名账本：解决佳明的「幽灵条目」bug。
//!
//! 背景：佳明手表有个坑——某个文件名一旦在手表上出现过（哪怕后来删了），
//! 再用同名传进去会被静默丢弃、不报错。所以「永不复用文件名」是唯一根治办法。
//!
//! 做法：每台手表一个账本文件（按序列号区分），append-only 的 JSONL。
//! 每次上传前先 `reserve` 一个全局递增的新名字（烧掉，永不复用），
//! 传完读回校验一致再 `confirm`。进程崩溃也没关系：名字已经烧掉，不会复用；
//! 内容没 confirm，下次会重传（用另一个新名字），绝不会留下幽灵条目。
//!
//! 本模块只管「文件名」这一件事，不碰 MTP、不碰内容去重（那是 sent.rs 的职责）。

use crate::model::RemoteSong;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 账本里的一行事件。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum LedgerEvent {
    /// 上传前登记：烧掉一个文件名。sha256 是「将要发出去的那份内容」的哈希。
    Reserve {
        name: String,
        sha256: String,
        folder: String,
        ts: i64,
    },
    /// 读回校验成功后确认：这个名字 + 内容确实落在表上了。
    Confirm {
        name: String,
        sha256: String,
        ts: i64,
    },
}

/// 一台手表的文件名账本（内存视图 + 磁盘 JSONL）。
#[derive(Debug)]
pub struct Ledger {
    path: PathBuf,
    /// 已分配过的全部名字（小写），无论是否 confirm —— 永不复用
    taken: HashSet<String>,
    /// 已 confirm 的 (名字, sha256)，用于判断"这份内容确实传成功过"
    confirmed: Vec<(String, String)>,
    /// 下一个序号（从 1 开始，全局递增）
    next_seq: u64,
}

impl Ledger {
    /// 打开（或新建）某台手表的账本。serial 会被清洗成安全的文件名片段。
    pub fn open(home: &Path, serial: &str) -> Result<Self> {
        let safe_serial: String = serial
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let dir = home.join(crate::config::APP_DIR_NAME);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("创建账本目录失败: {}", dir.display()))?;
        let path = dir.join(format!("ledger-{safe_serial}.jsonl"));

        let mut taken = HashSet::new();
        let mut confirmed = Vec::new();
        let mut next_seq = 1u64;

        // 用 read + 有损转换，而不是 read_to_string：崩在写一半的时候，尾巴可能是
        // 半个 UTF-8 字符，read_to_string 会整本读失败——那序号就退回 1、名字被
        // 复用，正好是账本要防的事。坏尾巴当坏行跳过就行。
        let raw = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => {
                return Err(err).with_context(|| format!("读不了账本 {}", path.display()));
            }
        };
        for line in String::from_utf8_lossy(&raw).lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<LedgerEvent>(line) {
                Ok(LedgerEvent::Reserve { name, .. }) => {
                    taken.insert(name.to_lowercase());
                    // 序号从名字里的 pl000123 恢复，保证重启后不倒退
                    if let Some(seq) = parse_seq(&name) {
                        next_seq = next_seq.max(seq.saturating_add(1));
                    }
                }
                Ok(LedgerEvent::Confirm { name, sha256, .. }) => {
                    if let Some(seq) = parse_seq(&name) {
                        next_seq = next_seq.max(seq.saturating_add(1));
                    }
                    taken.insert(name.to_lowercase());
                    confirmed.push((name, sha256));
                }
                Err(_) => {
                    // 坏行不致命：跳过并告警，不阻断传输
                    eprintln!("提示：账本 {} 有一行无法解析，已跳过", path.display());
                }
            }
        }

        Ok(Self {
            path,
            taken,
            confirmed,
            next_seq,
        })
    }

    /// 分配并烧掉一个新名字。名字形如 `晴天-pl000042.mp3`。
    /// 调用方应在真正发送前调用；一旦调用，这个名字就永不再给别人。
    ///
    /// 序号放在**结尾**而不是开头：手表上没有 ID3 标签时显示的是文件名，
    /// `晴天-pl000042` 比 `pl000042-晴天` 好认得多，排序也仍按歌名走。
    pub fn reserve(
        &mut self,
        base: &str,
        ext: &str,
        sha256: [u8; 32],
        folder: &str,
    ) -> Result<String> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let clean = sanitize_name(base);
        let ext = if ext.is_empty() { "mp3" } else { ext };
        // 名字里带全局递增的序号，而序号在 open 时是从账本里所有行（reserve 和
        // confirm）恢复出来的，所以这个名字一定没被用过——不需要再查 taken。
        // 原来这里有个 `while taken.contains(..) { 换下一个序号 }`，永远进不去。
        let name = format!("{clean}-pl{seq:06}.{ext}");

        let event = LedgerEvent::Reserve {
            name: name.clone(),
            sha256: hex::encode(sha256),
            folder: folder.to_string(),
            ts: now_millis(),
        };
        self.append(&event)?;
        self.taken.insert(name.to_lowercase());
        Ok(name)
    }

    /// 读回校验成功后确认。`sha256` 必须是「实际发到手表上那份字节」的哈希，
    /// 而不是原始文件指纹——播客会先写 genre 标签，两者字节不同。
    /// 只有 confirm 过的名字才算"真正传成功"，也是 verify 巡检的比对基准。
    pub fn confirm(&mut self, name: &str, sha256: [u8; 32]) -> Result<()> {
        let event = LedgerEvent::Confirm {
            name: name.to_string(),
            sha256: hex::encode(sha256),
            ts: now_millis(),
        };
        self.append(&event)?;
        self.confirmed.push((name.to_string(), hex::encode(sha256)));
        Ok(())
    }

    /// 取出所有已确认、应当还在手表上的 (名字, 内容哈希)，供 ferry verify 巡检。
    /// hex 解码失败的行跳过（老账本/坏行不致命）。
    pub fn confirmed_targets(&self) -> Vec<(String, [u8; 32])> {
        self.confirmed
            .iter()
            .filter_map(|(name, hex_str)| {
                let raw = hex::decode(hex_str).ok()?;
                let arr: [u8; 32] = raw.try_into().ok()?;
                Some((name.clone(), arr))
            })
            .collect()
    }

    /// 这份内容是否被 confirm 过（sha256 匹配才算，名字变了也认得出同一内容）
    pub fn is_sent(&self, sha256: [u8; 32]) -> bool {
        let hex = hex::encode(sha256);
        self.confirmed.iter().any(|(_, s)| *s == hex)
    }

    /// 这个名字是否已被占用（我们分配过的，一律不再用）
    pub fn is_name_taken(&self, name: &str) -> bool {
        self.taken.contains(&name.to_lowercase())
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn append(&self, event: &LedgerEvent) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).with_context(|| "创建账本目录失败")?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("打开账本失败: {}", self.path.display()))?;
        let mut line = serde_json::to_string(event).context("序列化账本事件失败")?;
        line.push('\n');
        f.write_all(line.as_bytes()).context("写入账本失败")?;
        // 尽力刷盘：确保崩溃时已烧掉的名字不会丢
        let _ = f.sync_all();
        Ok(())
    }
}

/// 给一批待传歌曲烧上新名字：把每首的 remote_name 换成账本分配的
/// 永不复用名，并把 (新名字 -> 原始指纹) 返回给调用方，供传完 confirm。
/// 必须在真正发送前调用（先烧名，崩溃也不复用）。
pub fn reserve_names(
    ledger: &mut Ledger,
    items: &mut [RemoteSong],
    folder: &str,
) -> Result<Vec<(String, [u8; 32])>> {
    let mut pending = Vec::with_capacity(items.len());
    for item in items.iter_mut() {
        let name = ledger.reserve(&item.local_name, &item.ext, item.fingerprint, folder)?;
        item.remote_name = name.clone();
        pending.push((name, item.fingerprint));
    }
    Ok(pending)
}

/// 从 `晴天-pl000042.mp3`（新格式）或 `pl000042-晴天.mp3`（旧账本格式）
/// 里解析出序号 42。
fn parse_seq(name: &str) -> Option<u64> {
    let (stem, _) = split_ext(name);
    if let Some(pos) = stem.rfind("-pl") {
        let digits = &stem[pos + 3..];
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            return digits.parse().ok();
        }
    }
    if let Some(rest) = stem.strip_prefix("pl") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with('-') {
            return digits.parse().ok();
        }
    }
    None
}

/// 剥掉账本序号标签，还原成用户看得懂的名字（`晴天-pl000042.mp3` → `晴天.mp3`）。
/// 没有序号标签时返回 `None`，兼容旧账本的前缀格式。
pub fn strip_seq_tag(name: &str) -> Option<String> {
    let (stem, ext) = split_ext(name);
    if let Some(pos) = stem.rfind("-pl") {
        let digits = &stem[pos + 3..];
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            return Some(format!("{}{ext}", &stem[..pos]));
        }
    }
    if let Some(rest) = stem.strip_prefix("pl") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with('-') {
            return Some(format!("{}{ext}", &rest[digits.len() + 1..]));
        }
    }
    None
}

/// 把 `名字.扩展名` 拆成（主干, ".扩展名"）。判不出扩展名时 ext 为空串。
fn split_ext(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((pre, ext))
            if !pre.is_empty()
                && !ext.is_empty()
                && ext.len() <= 5
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (pre, &name[pre.len()..])
        }
        _ => (name, ""),
    }
}

/// 清洗歌名：佳明不接受的路径/控制字符换成下划线，控制长度。
fn sanitize_name(base: &str) -> String {
    // 纯字符串处理，不经过 Path::file_stem —— 后者会把歌名里的 '/' 当路径分隔符，
    // 导致 "a/b.mp3" 只剩下 "b"，不符合"坏字符换下划线"的预期。
    let cleaned: String = base
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    // 去掉结尾的扩展名（如 .mp3），因为账本命名会再拼一次 ext
    let stem = cleaned
        .rsplit_once('.')
        .filter(|(pre, ext)| {
            !pre.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.len() <= 5
        })
        .map(|(pre, _)| pre)
        .unwrap_or(&cleaned);
    let trimmed = stem.trim().trim_matches('.');
    let truncated: String = trimmed.chars().take(80).collect();
    if truncated.is_empty() {
        "track".to_string()
    } else {
        truncated
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_home() -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ferry-ledger-{}-{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fp(n: u8) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[0] = n;
        out
    }

    #[test]
    fn reserve_burns_name_and_survives_reopen() {
        let home = temp_home();
        let name1;
        {
            let mut ledger = Ledger::open(&home, "SERIAL-001").unwrap();
            name1 = ledger.reserve("My Song", "mp3", fp(1), "Music").unwrap();
            assert_eq!(name1, "My Song-pl000001.mp3", "序号放结尾，手表上更好认");
            assert!(ledger.is_name_taken(&name1));
            assert!(!ledger.is_sent(fp(1)), "reserve 还不算已传");
        }
        {
            let mut ledger = Ledger::open(&home, "SERIAL-001").unwrap();
            let name2 = ledger.reserve("My Song", "mp3", fp(1), "Music").unwrap();
            assert_ne!(name1, name2, "重启后必须分配新名字，不能复用");
            assert_eq!(name2, "My Song-pl000002.mp3", "序号应从账本恢复到 2");
        }
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn confirm_marks_content_sent_by_hash() {
        let home = temp_home();
        let mut ledger = Ledger::open(&home, "SER2").unwrap();
        let name = ledger.reserve("Track", "m4a", fp(9), "Podcasts").unwrap();
        ledger.confirm(&name, fp(9)).unwrap();
        assert!(ledger.is_sent(fp(9)), "confirm 后内容算已传");
        assert!(!ledger.is_sent(fp(8)), "别的内容不算");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn crashed_reserve_name_never_reused() {
        let home = temp_home();
        let mut ledger = Ledger::open(&home, "SER3").unwrap();
        let burned = ledger.reserve("Same", "mp3", fp(3), "Music").unwrap();
        // 模拟崩溃：没有 confirm，直接重开
        drop(ledger);
        let mut ledger = Ledger::open(&home, "SER3").unwrap();
        let again = ledger.reserve("Same", "mp3", fp(3), "Music").unwrap();
        assert_ne!(burned, again, "崩溃残留的名字也不能复用");
        assert!(!ledger.is_sent(fp(3)), "没有 confirm 就不算已传，会重发");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn different_serial_has_separate_ledger() {
        let home = temp_home();
        let a = Ledger::open(&home, "WATCH-A").unwrap();
        let b = Ledger::open(&home, "WATCH-B").unwrap();
        assert_ne!(a.path(), b.path(), "不同手表用不同账本文件");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn sanitize_handles_bad_characters() {
        let s = sanitize_name("  a/b:c*?\"<>|.mp3  ");
        assert!(!s.contains('/'));
        assert!(!s.contains(':'));
        assert!(!s.contains('*'));
        assert!(!s.contains('?'));
        assert!(!s.contains('"'));
        assert!(!s.ends_with(".mp3"), "扩展名应被剥掉，账本会重新拼");
        assert!(s.starts_with("a_b_c_"), "坏字符应换成下划线");
    }

    #[test]
    fn parse_seq_reads_both_name_formats() {
        // 新格式：序号在结尾
        assert_eq!(parse_seq("晴天-pl000042.mp3"), Some(42));
        assert_eq!(parse_seq("x-pl000001.m4a"), Some(1));
        // 旧账本格式：序号在开头，仍要能认出来
        assert_eq!(parse_seq("pl000007-old.mp3"), Some(7));
        assert_eq!(parse_seq("weird"), None);
        assert_eq!(parse_seq("a-pl.mp3"), None, "没有数字不算");
    }

    #[test]
    fn strip_seq_tag_recovers_readable_name() {
        assert_eq!(
            strip_seq_tag("晴天-pl000042.mp3").as_deref(),
            Some("晴天.mp3")
        );
        assert_eq!(
            strip_seq_tag("pl000007-old.mp3").as_deref(),
            Some("old.mp3")
        );
        assert_eq!(strip_seq_tag("没有标签.mp3"), None);
        assert_eq!(strip_seq_tag("a-pl.mp3"), None);
    }

    #[test]
    fn confirmed_targets_roundtrip_hash_for_verify() {
        let home = temp_home();
        let mut ledger = Ledger::open(&home, "VERIFY1").unwrap();
        let name = ledger.reserve("Song", "mp3", fp(1), "Music").unwrap();
        let content_hash = fp(200);
        ledger.confirm(&name, content_hash).unwrap();

        let targets = ledger.confirmed_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, name);
        assert_eq!(
            targets[0].1, content_hash,
            "confirm 的哈希要能原样取回供 verify 比对"
        );

        // 注意：verify 基准是 content_hash，不是 reserve 时的原始指纹 fp(1)
        assert_ne!(targets[0].1, fp(1));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn confirmed_targets_skips_bad_hex_rows() {
        let home = temp_home();
        let dir = home.join(crate::config::APP_DIR_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger-VERIFY2.jsonl");
        std::fs::write(
            &path,
            format!(
                "{{\"event\":\"confirm\",\"name\":\"pl000001-ok.mp3\",\"sha256\":\"{}\",\"ts\":1}}\n\
                 {{\"event\":\"confirm\",\"name\":\"pl000002-bad.mp3\",\"sha256\":\"zz\",\"ts\":2}}\n",
                hex::encode(fp(7))
            ),
        )
        .unwrap();
        let ledger = Ledger::open(&home, "VERIFY2").unwrap();
        let targets = ledger.confirmed_targets();
        assert_eq!(targets.len(), 1, "坏 hex 行被跳过，不致命");
        assert_eq!(targets[0].1, fp(7));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn bad_line_does_not_break_load() {
        let home = temp_home();
        let dir = home.join(crate::config::APP_DIR_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger-SER4.jsonl");
        std::fs::write(&path, "not json\n{\"event\":\"reserve\",\"name\":\"pl000005-x.mp3\",\"sha256\":\"aa\",\"folder\":\"Music\",\"ts\":1}\n").unwrap();
        let ledger = Ledger::open(&home, "SER4").unwrap();
        assert_eq!(ledger.next_seq(), 6, "坏行被跳过，好行的序号仍生效");
        std::fs::remove_dir_all(&home).ok();
    }

    /// 崩在写一半的时候，尾巴可能是半个 UTF-8 字符。整本读失败会悄悄把序号退回 1，
    /// 于是名字被复用、佳明静默吞掉上传——正好是账本存在的意义所在。
    #[test]
    fn 崩在半行也不会把整本账本作废() {
        let home = temp_home();
        let dir = home.join(crate::config::APP_DIR_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes =
            b"{\"event\":\"reserve\",\"name\":\"\xe6\x99\xb4-pl000007.mp3\",\"sha256\":\"aa\",\"folder\":\"Music\",\"ts\":1}\n"
                .to_vec();
        bytes.extend_from_slice(&[0xe6, 0x99]); // 下一行只写了一半的字
        std::fs::write(dir.join("ledger-SER9.jsonl"), &bytes).unwrap();

        let ledger = Ledger::open(&home, "SER9").unwrap();
        assert_eq!(ledger.next_seq(), 8, "前面那整行仍然生效，坏尾巴只丢一行");
        std::fs::remove_dir_all(&home).ok();
    }

    /// 只确认过、没留下 reserve 行的账本（比如 reserve 行被手删了）也要把序号推上去，
    /// 否则重新分配时正好撞上已经 confirm 的名字。
    #[test]
    fn 只有确认行的账本也要把序号推上去() {
        let home = temp_home();
        let dir = home.join(crate::config::APP_DIR_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ledger-SER5.jsonl"),
            format!(
                "{{\"event\":\"confirm\",\"name\":\"晴天-pl000042.mp3\",\"sha256\":\"{}\",\"ts\":1}}\n",
                hex::encode(fp(1))
            ),
        )
        .unwrap();
        let mut ledger = Ledger::open(&home, "SER5").unwrap();
        assert_eq!(ledger.next_seq(), 43, "confirm 过的名字也占号");
        let name = ledger.reserve("晴天", "mp3", fp(2), "Music").unwrap();
        assert_eq!(name, "晴天-pl000043.mp3");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn 占用判断不分大小写() {
        let home = temp_home();
        let mut ledger = Ledger::open(&home, "SER6").unwrap();
        let name = ledger.reserve("Song", "mp3", fp(1), "Music").unwrap();
        assert!(ledger.is_name_taken(&name));
        assert!(
            ledger.is_name_taken(&name.to_uppercase()),
            "手表文件系统不分大小写，大写同名也算占用"
        );
        assert!(!ledger.is_name_taken("别的名字-pl999999.mp3"));
        std::fs::remove_dir_all(&home).ok();
    }

    fn song(local_name: &str, fingerprint: [u8; 32]) -> RemoteSong {
        let ext = local_name
            .rsplit_once('.')
            .map(|(_, e)| e.to_string())
            .unwrap_or_else(|| "mp3".into());
        RemoteSong {
            path: PathBuf::from(local_name),
            local_name: local_name.to_string(),
            remote_name: String::new(),
            size: 1,
            ext,
            fingerprint,
        }
    }

    #[test]
    fn 批量烧名把新名字写回每个条目() {
        let home = temp_home();
        let mut ledger = Ledger::open(&home, "SER7").unwrap();
        let mut items = vec![song("晴天.mp3", fp(1)), song("夜曲.flac", fp(2))];
        let pending = reserve_names(&mut ledger, &mut items, "Music").unwrap();

        assert_eq!(items[0].remote_name, "晴天-pl000001.mp3");
        assert_eq!(items[1].remote_name, "夜曲-pl000002.flac");
        assert_eq!(
            pending,
            vec![
                ("晴天-pl000001.mp3".to_string(), fp(1)),
                ("夜曲-pl000002.flac".to_string(), fp(2)),
            ],
            "要带回原始指纹，传完才能 confirm 这份内容"
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn 账本行里记的是毫秒时间戳() {
        let home = temp_home();
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let mut ledger = Ledger::open(&home, "SER8").unwrap();
        ledger.reserve("Song", "mp3", fp(1), "Music").unwrap();

        let text = std::fs::read_to_string(ledger.path()).unwrap();
        let line: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
        let ts = line["ts"].as_i64().unwrap();
        assert!(ts >= before, "不能是写死的小数字：{ts} < {before}");
        assert!(ts < before + 60_000, "得是毫秒，不是秒：{ts}");
        std::fs::remove_dir_all(&home).ok();
    }

    /// 新格式（序号在结尾）判不出来时，还要能退回旧格式（序号在开头）。
    /// `&&` 写成 `||` 会让它在第一段就返回 None，旧格式就永远走不到。
    #[test]
    fn 新格式判不出来时退回旧格式() {
        assert_eq!(parse_seq("pl000007-plabc.mp3"), Some(7));
        assert_eq!(
            strip_seq_tag("pl000007-plabc.mp3").as_deref(),
            Some("plabc.mp3")
        );
        // 只是以 pl 开头的名字，后面没跟 '-'，不是账本名
        assert_eq!(parse_seq("pl000012abc.mp3"), None);
        assert_eq!(strip_seq_tag("pl000012abc.mp3"), None);
    }

    /// 这四种都不算扩展名：空主干、空扩展名、超长、含非字母数字。
    /// 保守不切——切了就会把 `song-pl000042.` 的序号认出来，等于认错名字。
    #[test]
    fn 不像扩展名就不切() {
        assert_eq!(parse_seq("song-pl000042."), None);
        assert_eq!(parse_seq("song-pl000042.m4a!"), None);
        assert_eq!(parse_seq("song-pl000042.verylongext"), None);
        assert_eq!(parse_seq(".mp3"), None);
    }

    /// 只有「文件不存在」可以当成空账本。读不了（权限、同名的目录）必须报错：
    /// 当成空账本等于把序号退回 1，之后每个名字都可能撞上手表上已有的文件。
    #[test]
    fn 账本读不了要报错而不是当成空的() {
        let home = temp_home();
        let dir = home.join(crate::config::APP_DIR_NAME);
        // 同名建个目录：读它会报「是个目录」，不是 NotFound
        std::fs::create_dir_all(dir.join("ledger-SER10.jsonl")).unwrap();
        let err = Ledger::open(&home, "SER10").unwrap_err();
        assert!(format!("{err:#}").contains("读不了账本"), "{err:#}");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn 清洗歌名把控制字符和路径符号都换掉() {
        assert_eq!(sanitize_name("a\tb"), "a_b", "控制字符也要换");
        assert_eq!(sanitize_name("a\\b"), "a_b");
        assert_eq!(sanitize_name("a<b"), "a_b");
        assert_eq!(sanitize_name("a>b"), "a_b");
        assert_eq!(sanitize_name("a|b"), "a_b");
        assert_eq!(sanitize_name("...."), "track", "只剩点就退回 track");
    }

    /// 只有「像扩展名」的尾巴才剥（≤5 位、字母数字）。剥错了会连歌名一起吃掉。
    #[test]
    fn 清洗歌名只剥像扩展名的尾巴() {
        assert_eq!(sanitize_name("song.mp3"), "song");
        assert_eq!(sanitize_name("song.verylongext"), "song.verylongext");
        assert_eq!(sanitize_name("song.m4a!"), "song.m4a!");
    }
}
