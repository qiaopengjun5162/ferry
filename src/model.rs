//! 通用数据结构。这一层不依赖任何 MTP 库，方便将来替换底层实现。

use crate::folder::TargetFolder;
use std::path::PathBuf;

/// 一首待传的本地音乐。`fingerprint` 是内容指纹，用于去重和判断"是否已传"，
/// 不依赖文件名——同一个内容换名字也能认出来。
#[derive(Clone, Debug)]
pub struct Song {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    /// 来源标注（家目录下第一层），仅用于界面区分
    pub source: String,
    /// 扩展名（小写，不含点）。由底层决定映射成哪个 MTP 文件类型
    pub ext: String,
    /// 内容指纹：整首文件的 SHA-256，跨版本稳定、可用于读回校验
    pub fingerprint: [u8; 32],
}

impl Song {
    pub fn size_label(&self) -> String {
        super::util::human(self.size)
    }
}

/// 计划真正发给手表的文件：本地路径 + 手表上的最终文件名。
/// 名字由 plan 层决定（可能被改写以避开佳明的幽灵条目 bug）。
#[derive(Clone, Debug)]
pub struct RemoteSong {
    pub path: PathBuf,
    pub local_name: String,
    pub remote_name: String,
    pub size: u64,
    pub ext: String,
    pub fingerprint: [u8; 32],
}

/// 手表某一目录里现有的文件
#[derive(Clone, Debug)]
pub struct StoredTrack {
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct FolderContents {
    pub folder: TargetFolder,
    pub tracks: Vec<StoredTrack>,
}

/// 手表当前的概况
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    /// 设备序列号，账本按它分片（每台手表一个账本）
    pub serial: String,
    pub total: u64,
    pub free: u64,
    /// 三个媒体目录各自的内容
    pub folders: Vec<FolderContents>,
}

impl DeviceInfo {
    pub fn tracks(&self, folder: TargetFolder) -> &[StoredTrack] {
        self.folders
            .iter()
            .find(|f| f.folder == folder)
            .map(|f| f.tracks.as_slice())
            .unwrap_or(&[])
    }

    pub fn track_count(&self, folder: TargetFolder) -> usize {
        self.tracks(folder).len()
    }

    pub fn all_tracks(&self) -> usize {
        self.folders.iter().map(|f| f.tracks.len()).sum()
    }

    /// 除指定目录外，另外两个目录里的文件（用于「这份内容已经存在别处」的判断）
    pub fn other_tracks(&self, folder: TargetFolder) -> Vec<StoredTrack> {
        self.folders
            .iter()
            .filter(|f| f.folder != folder)
            .flat_map(|f| f.tracks.iter().cloned())
            .collect()
    }
}

/// 一首读回校验通过的文件，带两种哈希，各归各用：
/// - `fingerprint`：原始文件指纹，写进 sent.txt 做内容去重（内容一样换名也认得出）
/// - `content_hash`：真正发到手表上的那份字节的哈希。播客/有声书会先写 genre 标签，
///   字节已变，所以校验和巡检都必须以它为准，不能用原始指纹。
#[derive(Clone, Debug)]
pub struct VerifiedUpload {
    pub name: String,
    pub fingerprint: [u8; 32],
    pub content_hash: [u8; 32],
}

/// 一次批量传输的结果
#[derive(Debug, Default)]
pub struct UploadReport {
    /// MTP 接口返回成功的文件数
    pub ok: usize,
    pub fail: usize,
    pub failed: Vec<(String, String)>,
    /// 接口说成功、但传完在手表目录里找不到的文件（佳明幽灵条目或写入被吞）
    pub missing: Vec<String>,
    /// 读回内容与本地不一致的文件（(名字, 说明)）—— 比"不在"更隐蔽的损坏
    pub mismatch: Vec<(String, String)>,
    /// 读回逐字节校验通过的文件。只有这里面的才写进账本 confirm / 已传记录。
    pub verified: Vec<VerifiedUpload>,
    /// 接口说成功、目录里也能看到名字，但读回是空的——**不能当成送进去了**。
    ///
    /// 实测过：塞一个 700KB 的假 MP3 进 Forerunner 265，MTP 返回成功、
    /// 目录列表里也查得到这个名字，读回却是 0 字节；拔线重插再看，文件根本不在。
    /// 只凭「名字在列表里」就宣布成功，就是拿用户的信任赌固件的行为。
    pub unverified: Vec<(String, String)>,
    /// 非致命提示（例如 ffmpeg 不可用、genre 标签没写成）
    pub notes: Vec<String>,
}

impl UploadReport {
    /// 真正在手表上确认存在的文件数（旧口径：只看在不在）
    pub fn verified(&self) -> usize {
        self.ok.saturating_sub(self.missing.len())
    }

    /// 读回逐字节校验通过的文件数（新口径，最严格）
    pub fn hash_verified(&self) -> usize {
        self.verified.len()
    }

    /// 全部成功且一个没丢、也没留下「没验上」的
    pub fn is_clean(&self) -> bool {
        self.fail == 0
            && self.missing.is_empty()
            && self.mismatch.is_empty()
            && self.unverified.is_empty()
    }

    /// 这一趟到底确认送进去了几件。只有哈希对上的才算。
    pub fn confirmed_count(&self) -> usize {
        self.hash_verified()
    }

    /// 记一件今天算「送进去了」。两种「算成功」的路径（读回对上、
    /// 读回通道不可用但文件确实在）都要走这一句，别一处 `+= 1` 一处忘了。
    pub fn ok_once(&mut self) {
        self.ok += 1;
    }

    /// 记一次失败：计数和原因一起加。
    ///
    /// 分两行写（`fail += 1` 和 `failed.push`）看着清楚，但复制到第六个分支时
    /// 总有一个会漏——表现是「失败 2 个」却只列出一条原因，或者反过来。
    /// 收成一个方法，就没有只加一边的写法了。
    pub fn fail_once(&mut self, name: &str, why: impl Into<String>) {
        self.fail += 1;
        self.failed.push((name.to_string(), why.into()));
    }
}

/// 一次主动巡检（ferry verify）的结果：把账本里确认过的文件逐个读回重新验一遍。
#[derive(Debug, Default)]
pub struct VerifyReport {
    /// 账本里记录、应当还在手表上的文件数
    pub expected: usize,
    /// 读回内容与账本记录完全一致
    pub ok: usize,
    /// 账本说传过、但手表上找不到了（被删 / 幽灵 / 换表）
    pub missing: Vec<String>,
    /// 手表上有、但读回内容与账本记录不符（内容被改坏 / 传错）
    pub corrupt: Vec<(String, String)>,
    /// 读回通道不可用，只确认了文件存在，没能校验内容
    pub unreadable: Vec<(String, String)>,
}

impl VerifyReport {
    /// 一切正常：该在的都在，内容都对
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.corrupt.is_empty() && self.unreadable.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(size: u64) -> Song {
        Song {
            path: PathBuf::from("/tmp/a.mp3"),
            name: "a.mp3".into(),
            size,
            source: "Music".into(),
            ext: "mp3".into(),
            fingerprint: [0u8; 32],
        }
    }

    fn track(name: &str) -> StoredTrack {
        StoredTrack {
            name: name.into(),
            size: 1,
        }
    }

    /// 一首歌、播客一首、有声书两首。数量各不相同，数错就看得出来。
    fn 三目录() -> DeviceInfo {
        DeviceInfo {
            name: "Forerunner 265".into(),
            serial: "FR265-abc".into(),
            total: 8_000_000_000,
            free: 3_000_000_000,
            folders: vec![
                FolderContents {
                    folder: TargetFolder::Music,
                    tracks: vec![track("歌.mp3")],
                },
                FolderContents {
                    folder: TargetFolder::Podcasts,
                    tracks: vec![track("播客.mp3")],
                },
                FolderContents {
                    folder: TargetFolder::Audiobooks,
                    tracks: vec![track("书一.mp3"), track("书二.mp3")],
                },
            ],
        }
    }

    #[test]
    fn 大小标签走同一条人话格式() {
        // 用户看到的「1.54 KB」和别处（清单、进度）得是同一套写法
        assert_eq!(song(1536).size_label(), "1.54 KB");
        assert_eq!(song(1536).size_label(), crate::util::human(1536));
    }

    #[test]
    fn 三个目录各数各的也能一起数() {
        let info = 三目录();
        assert_eq!(info.track_count(TargetFolder::Music), 1);
        assert_eq!(info.track_count(TargetFolder::Podcasts), 1);
        assert_eq!(info.track_count(TargetFolder::Audiobooks), 2);
        assert_eq!(info.tracks(TargetFolder::Audiobooks)[1].name, "书二.mp3");
        assert_eq!(info.all_tracks(), 4, "1 + 1 + 2");
    }

    #[test]
    fn 别的目录里的文件不混进来() {
        // 判断「这份内容已经存在别的地方」时用的就是它
        let info = 三目录();
        let other = info.other_tracks(TargetFolder::Music);
        assert_eq!(other.len(), 3, "播客 1 首 + 有声书 2 首");
        assert!(
            other.iter().all(|t| t.name != "歌.mp3"),
            "本目录的不能算进来：{other:?}"
        );

        let other = info.other_tracks(TargetFolder::Audiobooks);
        assert_eq!(other.len(), 2);
        assert_eq!(other[0].name, "歌.mp3");
    }

    #[test]
    fn 目录里没有这一档时当零处理() {
        // 固件可能根本不报某个目录，这时候不能整块报错
        let info = DeviceInfo {
            name: "老的".into(),
            serial: "s".into(),
            total: 1,
            free: 0,
            folders: vec![FolderContents {
                folder: TargetFolder::Music,
                tracks: vec![track("a.mp3")],
            }],
        };
        assert_eq!(info.track_count(TargetFolder::Podcasts), 0);
        assert!(info.tracks(TargetFolder::Podcasts).is_empty());
        assert_eq!(info.all_tracks(), 1);
    }

    #[test]
    fn 在不在手表上看的是数出来少了几个() {
        let mut r = UploadReport {
            ok: 3,
            ..Default::default()
        };
        assert_eq!(r.verified(), 3);
        r.missing.push("幽灵.mp3".into());
        assert_eq!(r.verified(), 2, "接口说成功、目录里查不到的，不能算在");

        // fail 和 missing 是两批文件，别互相扣
        r.fail_once("坏.mp3", "打不开");
        assert_eq!(r.verified(), 2);
    }

    /// 回归：「读回 0 字节」不能被当成干净的一次传输。
    ///
    /// 那一档以前的处理是往 notes 里塞一句提示，于是 is_clean() 仍然是 true，
    /// 上游就敢在屏幕上写「都送进去了」——可文件根本不在表上。
    #[test]
    fn 有没验上的就不算干净() {
        let r = UploadReport {
            ok: 1,
            unverified: vec![("晴天.mp3".into(), "读回 0 字节".into())],
            ..Default::default()
        };
        assert!(!r.is_clean(), "没验上还报干净：{r:?}");
        assert_eq!(r.confirmed_count(), 0, "没验上就不该算进确认件数");
    }

    #[test]
    fn 一件没验上也不是零件事() {
        let r = UploadReport {
            verified: vec![VerifiedUpload {
                name: "a.mp3".into(),
                fingerprint: [0u8; 32],
                content_hash: [0u8; 32],
            }],
            ..Default::default()
        };
        assert_eq!(r.confirmed_count(), 1);
        assert!(r.is_clean());
    }

    #[test]
    fn 记一次失败要把数字和原因一起加上() {
        let mut r = UploadReport::default();
        r.fail_once("晴天.mp3", "读回 0 字节");
        assert_eq!(r.fail, 1);
        assert_eq!(
            r.failed,
            vec![("晴天.mp3".to_string(), "读回 0 字节".to_string())]
        );
        assert!(!r.is_clean(), "有失败就不算干净");

        // 第二次接着加，不会覆盖前一条
        r.fail_once("七里香.mp3", "打开文件失败");
        assert_eq!(r.fail, 2);
        assert_eq!(r.failed.len(), 2);
        assert_eq!(r.failed[1].0, "七里香.mp3");
    }

    #[test]
    fn verify_report_clean_only_when_nothing_wrong() {
        let mut r = VerifyReport {
            expected: 3,
            ok: 3,
            ..Default::default()
        };
        assert!(r.is_clean());
        r.missing.push("gone.mp3".into());
        assert!(!r.is_clean(), "丢失一首就不干净");
        r.missing.clear();
        r.corrupt.push(("bad.mp3".into(), "hash 不符".into()));
        assert!(!r.is_clean(), "内容不符也不干净");
        r.corrupt.clear();
        r.unreadable.push(("x.mp3".into(), "读回失败".into()));
        assert!(!r.is_clean(), "无法读回同样算问题");
    }
}
