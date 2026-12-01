//! 最小 ZIP 读取器：只干一件事——把压缩包里的活动文件抠出来。
//!
//! 咕咚的「设置 → 备份与恢复 → 导出数据」给的是一个 zip 包，
//! 里面混着轨迹文件和各种说明文件。让人先手动解压再导入，
//! 等于把最麻烦的一步又还回去了，所以这里直接自己读。
//!
//! 只支持实际会遇到的两类：stored（不压缩）和 deflate。
//! 从**中央目录**取尺寸而不是本地头，因为带 data descriptor 的 zip
//! 本地头里的长度是 0，照它读会读到一堆垃圾。
//!
//! 三件事这里刻意不做：
//!
//! 1. **不校验 CRC**。坏包的表现是「解析失败」，不会写坏别的东西，
//!    完整性检查是解压工具的活。
//! 2. **不按条目名建目录**。名字只用来挑扩展名，所以 `../../evil.gpx`
//!    不会有任何机会落到目录外面；解出来的文件一律改名成 `zip-0001.gpx`。
//! 3. **不信本地头里的长度**，也**不信 deflate 流的自述**：解压时按声明
//!    大小封顶，多的直接判坏。压缩炸弹（几十 KB 膨胀成几个 GB）就是靠这条挡的。

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LOCAL_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

/// 目录尾记录 22 字节，目录项固定头 46 字节，本地头 30 字节。
const EOCD_LEN: usize = 22;
const CD_HDR_LEN: usize = 46;
const LOCAL_HDR_LEN: usize = 30;

/// 解压时先按这个大小备缓冲区：声明说 200MB 也不照着一次性分配。
const PREALLOC_BYTES: usize = 65_536;

/// 单个条目解压后的上限（256 MiB）：误读一个几百 MB 的包不该把内存吃满。
const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
/// 压缩包本体的上限（1 GiB）：再大就让人自己解压。
const MAX_ZIP_BYTES: u64 = 1024 * 1024 * 1024;
/// 一个包里最多解出多少个活动文件。
const MAX_ENTRIES: usize = 2000;

/// 单个条目在中央目录里登记的信息。
#[derive(Debug)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub comp_size: u64,
    pub uncomp_size: u64,
    local_off: u64,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// 从末尾往回找目录尾记录（EOCD）。注释最长 65535 字节，所以最多回看 66KB。
fn find_eocd(bytes: &[u8]) -> Option<usize> {
    let top = bytes.len().checked_sub(EOCD_LEN)?;
    let floor = bytes.len().saturating_sub(66_000);
    for i in (floor..=top).rev() {
        // i 恒 <= len - 22，切片一定在界内。
        if !bytes[i..].starts_with(&EOCD_SIG) {
            continue;
        }
        let comment = u16le(bytes, i + 20) as usize;
        if i.saturating_add(EOCD_LEN).saturating_add(comment) <= bytes.len() {
            return Some(i);
        }
    }
    None
}

/// 列出压缩包里所有条目（不读内容）。
pub fn list(bytes: &[u8]) -> Result<Vec<Entry>> {
    let eocd = find_eocd(bytes).context("这不是有效的 zip（找不到目录尾）")?;
    let total = u16le(bytes, eocd + 10) as usize;
    let cd_size = u32le(bytes, eocd + 12);
    let cd_off = u32le(bytes, eocd + 16);
    if cd_off == u32::MAX || cd_size == u32::MAX {
        bail!("这是 zip64 格式，先自己解压再试");
    }
    let cd_off = cd_off as usize;
    // 合法包里目录区正好顶到目录尾；越过就说明目录区本身是坏的。
    if cd_off.saturating_add(cd_size as usize) > eocd {
        bail!("压缩包目录区越界，文件可能不完整");
    }

    let mut out = Vec::with_capacity(total.min(4096));
    let mut p = cd_off;
    for _ in 0..total {
        let Some(hdr) = bytes.get(p..p.saturating_add(CD_HDR_LEN)) else {
            break;
        };
        if hdr[..4] != CD_SIG {
            break; // 目录坏了就到此为止，已经读到的照用
        }
        let method = u16le(hdr, 10);
        let comp_size = u32le(hdr, 20) as u64;
        let uncomp_size = u32le(hdr, 24) as u64;
        let name_len = u16le(hdr, 28) as usize;
        let extra_len = u16le(hdr, 30) as usize;
        let comment_len = u16le(hdr, 32) as usize;
        let local_off = u32le(hdr, 42) as u64;
        let name_start = p.saturating_add(CD_HDR_LEN);
        let Some(name) = bytes.get(name_start..name_start.saturating_add(name_len)) else {
            break;
        };
        out.push(Entry {
            name: String::from_utf8_lossy(name).to_string(),
            method,
            comp_size,
            uncomp_size,
            local_off,
        });
        // 各项长度都来自文件本身，加爆了就 saturating；下一轮 get 会自己判越界。
        p = name_start
            .saturating_add(name_len)
            .saturating_add(extra_len)
            .saturating_add(comment_len);
    }
    Ok(out)
}

/// 读出一个条目的解压后内容。
pub fn read_entry(bytes: &[u8], e: &Entry) -> Result<Vec<u8>> {
    let off = e.local_off as usize;
    let hdr = bytes
        .get(off..off.saturating_add(LOCAL_HDR_LEN))
        .context("压缩包内条目头损坏")?;
    if hdr[..4] != LOCAL_SIG {
        bail!("压缩包内条目头损坏");
    }
    let name_len = u16le(hdr, 26) as usize;
    let extra_len = u16le(hdr, 28) as usize;
    let data_start = off
        .saturating_add(LOCAL_HDR_LEN)
        .saturating_add(name_len)
        .saturating_add(extra_len);
    let raw = bytes
        .get(data_start..data_start.saturating_add(e.comp_size as usize))
        .context("压缩包内容被截断")?;

    match e.method {
        0 => Ok(raw.to_vec()),
        8 => inflate(raw, e.uncomp_size),
        m => bail!("不支持的压缩方式 {m}（只认 stored / deflate）"),
    }
}

/// deflate 解压，输出按**声明大小**封顶：声明多少就只认多少，多的判坏。
///
/// 声明大小本身不可信（它同样是文件里的一个数），但它是我们检查过、有上限的数：
/// 拿它当闸门，一个 1KB 的流想膨胀成 4GB 也会在第 cap+1 个字节处停下。
fn inflate(raw: &[u8], declared: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let cap = declared.min(MAX_ENTRY_BYTES) as usize;
    let mut out = Vec::with_capacity(cap.min(PREALLOC_BYTES));
    let mut dec = flate2::read::DeflateDecoder::new(raw).take((cap as u64).saturating_add(1));
    dec.read_to_end(&mut out)?;
    if out.len() > cap {
        bail!("压缩包条目解压后超过声明的 {cap} 字节，可能已损坏");
    }
    Ok(out)
}

/// 压缩包本体是否大到不该整个读进内存。单独抽出来是为了能测边界——
/// 造一个真的 1GB 文件来测不现实。
fn too_big_to_open(len: u64) -> bool {
    len > MAX_ZIP_BYTES
}

/// 把压缩包里所有 gpx / tcx / fit 解到 `dest`，返回解出来的路径和过程中的提醒。
pub fn extract_activities(zip_path: &Path, dest: &Path) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let meta = std::fs::metadata(zip_path)?;
    if too_big_to_open(meta.len()) {
        bail!("压缩包超过 1GB，先自己解压再试");
    }
    let bytes = std::fs::read(zip_path)?;
    let entries = list(&bytes)?;

    std::fs::create_dir_all(dest)?;
    let mut out = Vec::new();
    let mut notes = Vec::new();

    for (e, ext) in entries
        .iter()
        .filter_map(|e| activity_ext(&e.name).map(|ext| (e, ext)))
    {
        if out.len() >= MAX_ENTRIES {
            notes.push(format!(
                "{} 里活动文件太多，只取了前 {MAX_ENTRIES} 个",
                zip_path.display()
            ));
            break;
        }
        if e.uncomp_size > MAX_ENTRY_BYTES {
            notes.push(format!("{} 太大（{}），已跳过", e.name, e.uncomp_size));
            continue;
        }
        let data = match read_entry(&bytes, e) {
            Ok(d) => d,
            Err(err) => {
                notes.push(format!("{} 解压失败：{err}", e.name));
                continue;
            }
        };
        // 中文系统打的包多半是 GBK，条目名到这里可能已是乱码；
        // 名字只用来挑扩展名，输出文件统一重排，避免出现一串问号。
        let path = dest.join(format!("zip-{:04}.{ext}", out.len() + 1));
        std::fs::write(&path, data).with_context(|| format!("写不出 {}", path.display()))?;
        out.push(path);
    }
    Ok((out, notes))
}

/// 只认 gpx / tcx / fit 三种扩展名（大小写都算），返回归一化后的扩展名。
///
/// 用 `rsplit_once('.')` 而不是 `rsplit('.').next()`：后者对没有点的名字
/// 会返回整个名字，等于把 `readme` 当成扩展名。
fn activity_ext(name: &str) -> Option<String> {
    let (_, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    matches!(ext.as_str(), "gpx" | "tcx" | "fit").then_some(ext)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 手搓一个最小 zip：条目用指定压缩方式写入。
    /// 这样测试不依赖外部压缩工具，也能覆盖 stored / deflate 两条路。
    pub(crate) fn build_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        use std::io::Write;
        let mut local = Vec::new();
        let mut central = Vec::new();
        let mut offsets = Vec::new();

        for (name, data, deflate) in files {
            let offset = local.len() as u32;
            offsets.push(offset);
            let payload = if *deflate {
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(data).unwrap();
                enc.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if *deflate { 8 } else { 0 };

            local.extend_from_slice(&LOCAL_SIG);
            local.extend_from_slice(&20u16.to_le_bytes()); // version
            local.extend_from_slice(&0u16.to_le_bytes()); // flags
            local.extend_from_slice(&method.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes()); // time
            local.extend_from_slice(&0u16.to_le_bytes()); // date
            local.extend_from_slice(&0u32.to_le_bytes()); // crc
            local.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(name.len() as u16).to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes()); // extra
            local.extend_from_slice(name.as_bytes());
            local.extend_from_slice(&payload);
        }

        for (i, (name, data, deflate)) in files.iter().enumerate() {
            let payload_len = {
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(data).unwrap();
                if *deflate {
                    enc.finish().unwrap().len()
                } else {
                    data.len()
                }
            };
            let method: u16 = if *deflate { 8 } else { 0 };
            central.extend_from_slice(&CD_SIG);
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(payload_len as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk
            central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
            central.extend_from_slice(&0u32.to_le_bytes()); // external attr
            central.extend_from_slice(&offsets[i].to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }

        let cd_off = local.len() as u32;
        let mut out = local;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIG);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    // ---------------------------------------------------------------- 改包

    /// 目录尾记录的起点。
    fn eocd_at(zip: &[u8]) -> usize {
        find_eocd(zip).expect("测试包一定有目录尾")
    }

    /// 第 `idx` 个目录项记录的起点。
    fn cd_at(zip: &[u8], idx: usize) -> usize {
        let mut p = u32le(zip, eocd_at(zip) + 16) as usize;
        for _ in 0..idx {
            p += CD_HDR_LEN
                + u16le(zip, p + 28) as usize
                + u16le(zip, p + 30) as usize
                + u16le(zip, p + 32) as usize;
        }
        p
    }

    fn set_u16(zip: &mut [u8], off: usize, v: u16) {
        zip[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn set_u32(zip: &mut [u8], off: usize, v: u32) {
        zip[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// 把包写进临时目录，返回（临时目录, zip 路径）。
    fn write_zip(zip: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pack.zip");
        std::fs::write(&path, zip).unwrap();
        (dir, path)
    }

    // ---------------------------------------------------------------- 基础

    #[test]
    fn 小端读数() {
        // 每个字节都不一样：`b[o + 1]` 写成 `b[o - 1]` 会 panic 或读错。
        assert_eq!(u16le(&[0x34, 0x12], 0), 0x1234);
        assert_eq!(u32le(&[0x78, 0x56, 0x34, 0x12], 0), 0x1234_5678);
    }

    #[test]
    fn 解开压缩包里的轨迹_跳过别的文件() {
        let gpx = b"<?xml version=\"1.0\"?><gpx></gpx>".to_vec();
        let zip = build_zip(&[
            ("2024/track.gpx", &gpx, true),
            ("readme.txt", b"hello".as_slice(), true),
            (
                "2024/other.tcx",
                b"<TrainingCenterDatabase/>".as_slice(),
                false,
            ),
        ]);
        let (_dir, zpath) = write_zip(&zip);
        let dest = zpath.with_file_name("out");

        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert_eq!(files.len(), 2, "应只解出 gpx 和 tcx");
        assert!(notes.is_empty(), "这个包没有毛病，不该有提醒：{notes:?}");
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().any(|n| n.ends_with(".gpx")));
        assert!(names.iter().any(|n| n.ends_with(".tcx")));
        assert_eq!(std::fs::read(&files[0]).unwrap(), gpx, "deflate 要还原原文");
    }

    #[test]
    fn 目录项的名字和尺寸都对得上() {
        let zip = build_zip(&[("2024/track.gpx", b"abcde".as_slice(), false)]);
        let entries = list(&zip).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "2024/track.gpx");
        assert_eq!(entries[0].method, 0);
        assert_eq!(entries[0].comp_size, 5);
        assert_eq!(entries[0].uncomp_size, 5);
    }

    #[test]
    fn 空压缩包就是没有活动文件() {
        let zip = build_zip(&[]);
        assert!(list(&zip).unwrap().is_empty());
        let (_dir, zpath) = write_zip(&zip);
        let dest = zpath.with_file_name("out");
        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert!(files.is_empty());
        assert!(notes.is_empty());
    }

    // ------------------------------------------------------------ 找目录尾

    #[test]
    fn 不是zip的文件给不出目录尾() {
        // 超过 22 字节：短于目录尾长度的输入走的是另一条提前返回的路。
        let junk = vec![b'x'; 200];
        assert!(find_eocd(&junk).is_none());

        let dir = tempfile::tempdir().unwrap();
        let zpath = dir.path().join("bad.zip");
        std::fs::write(&zpath, &junk).unwrap();
        let err = extract_activities(&zpath, &dir.path().join("out")).unwrap_err();
        assert!(
            format!("{err:#}").contains("zip"),
            "错误信息要能看懂：{err:#}"
        );
    }

    #[test]
    fn 目录尾后面跟着垃圾也能找回来() {
        // 有些工具会在包尾追加数据/签名，这时候必须往回扫几格才能找到目录尾。
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), true)]);
        let real = eocd_at(&zip);
        zip.extend_from_slice(b"trailing-junk!");
        assert_eq!(find_eocd(&zip), Some(real));
        assert_eq!(list(&zip).unwrap().len(), 1);
    }

    #[test]
    fn 带注释的zip也认() {
        // 目录尾最后两字节是注释长度，注释跟在后面。注释让「界内」这道判据
        // 从 `i + 22 <= len` 变成 `i + 22 + 注释长度 <= len`，两种写法都得对。
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), true)]);
        let eocd = eocd_at(&zip);
        set_u16(&mut zip, eocd + 20, 5);
        zip.extend_from_slice(b"hello");
        assert_eq!(find_eocd(&zip), Some(eocd));
        assert_eq!(list(&zip).unwrap().len(), 1);
    }

    #[test]
    fn 假目录尾的注释长度离谱时继续往前找() {
        // 包尾有个长得像目录尾的东西，但它自述的注释长度超出文件范围——
        // 必须跳过它，回头找真正的目录尾，而不是认下这个假的。
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), true)]);
        let real = eocd_at(&zip);
        let fake = zip.len();
        zip.extend_from_slice(&EOCD_SIG);
        zip.extend_from_slice(&[0u8; 18]);
        set_u16(&mut zip, fake + 20, 0xFFFF);
        assert_eq!(find_eocd(&zip), Some(real), "假的注释长度越界，得跳过");
        assert_eq!(list(&zip).unwrap().len(), 1);
    }

    // ---------------------------------------------------------------- 目录区

    #[test]
    fn zip64给出人话提示() {
        // 两个字段各自单独触发（`||` 写成 `&&` 只有两个都写满才认）。
        let base = build_zip(&[("a.gpx", b"data".as_slice(), false)]);
        let eocd = eocd_at(&base);

        let mut size_max = base.clone();
        set_u32(&mut size_max, eocd + 12, u32::MAX);
        let err = list(&size_max).unwrap_err();
        assert!(format!("{err:#}").contains("zip64"), "{err:#}");

        let mut off_max = base.clone();
        set_u32(&mut off_max, eocd + 16, u32::MAX);
        let err = list(&off_max).unwrap_err();
        assert!(format!("{err:#}").contains("zip64"), "{err:#}");
    }

    #[test]
    fn 目录区越过目录尾就报不完整() {
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), false)]);
        let eocd = eocd_at(&zip);
        let cd_size = u32le(&zip, eocd + 12);
        // 目录区自述长度比实际多 1 字节，就压到目录尾身上了。
        set_u32(&mut zip, eocd + 12, cd_size + 1);
        let err = list(&zip).unwrap_err();
        assert!(format!("{err:#}").contains("越界"), "{err:#}");
    }

    #[test]
    fn 目录项地址越界时不是panic() {
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), false)]);
        let cd = cd_at(&zip, 0);
        set_u32(&mut zip, cd + 42, 0xFFFF);
        let entries = list(&zip).unwrap();
        assert_eq!(entries.len(), 1, "目录还能读出来，只是条目地址是坏的");
        let err = read_entry(&zip, &entries[0]).unwrap_err();
        assert!(format!("{err:#}").contains("条目头损坏"), "{err:#}");
    }

    // ---------------------------------------------------------------- 条目

    #[test]
    fn 本地头签名坏了要报错() {
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), false)]);
        zip[0] = 0; // 打坏本地头签名，边界本身没问题
        let entries = list(&zip).unwrap();
        let err = read_entry(&zip, &entries[0]).unwrap_err();
        assert!(format!("{err:#}").contains("条目头损坏"), "{err:#}");
    }

    #[test]
    fn 内容被截断要报错() {
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), false)]);
        let cd = cd_at(&zip, 0);
        set_u32(&mut zip, cd + 20, 9999); // 声明压缩后有 9999 字节
        let entries = list(&zip).unwrap();
        let err = read_entry(&zip, &entries[0]).unwrap_err();
        assert!(format!("{err:#}").contains("截断"), "{err:#}");
    }

    #[test]
    fn 不认识的压缩方式要说清楚() {
        let mut zip = build_zip(&[("a.gpx", b"data".as_slice(), false)]);
        let cd = cd_at(&zip, 0);
        set_u16(&mut zip, cd + 10, 12); // 12 = bzip2
        let entries = list(&zip).unwrap();
        let err = read_entry(&zip, &entries[0]).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("压缩方式") && msg.contains("12"), "{msg}");
    }

    #[test]
    fn 解压后超过声明大小就判坏() {
        // 100KB 的零，声明却只有 10 字节——压缩炸弹的最小样本。
        let bomb = vec![0u8; 100 * 1024];
        let mut zip = build_zip(&[("bomb.gpx", &bomb, true)]);
        let cd = cd_at(&zip, 0);
        set_u32(&mut zip, cd + 24, 10);
        let entries = list(&zip).unwrap();
        let err = read_entry(&zip, &entries[0]).unwrap_err();
        assert!(format!("{err:#}").contains("超过声明"), "{err:#}");
    }

    #[test]
    fn 声明多少就解出多少() {
        // 反面对照：声明正确时不能误判成炸弹。
        let data = vec![7u8; 100 * 1024];
        let zip = build_zip(&[("ok.gpx", &data, true)]);
        let entries = list(&zip).unwrap();
        assert_eq!(read_entry(&zip, &entries[0]).unwrap(), data);
    }

    // ---------------------------------------------------------------- 上限

    #[test]
    fn 单个文件的上限是256兆() {
        // 声明的解压后大小正好等于上限：不算太大；多一个字节：跳过。
        // 用字面量而不是常量，常量被改坏时这两条会红。
        let mut ok = build_zip(&[("big.gpx", b"data".as_slice(), false)]);
        let cd = cd_at(&ok, 0);
        set_u32(&mut ok, cd + 24, 256 * 1024 * 1024);
        let (_dir, zpath) = write_zip(&ok);
        let dest = zpath.with_file_name("out");
        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert_eq!(files.len(), 1, "正好等于上限不该被跳过：{notes:?}");
        assert!(notes.is_empty());

        let mut over = build_zip(&[("big.gpx", b"data".as_slice(), false)]);
        let cd = cd_at(&over, 0);
        set_u32(&mut over, cd + 24, 256 * 1024 * 1024 + 1);
        let (_dir2, zpath2) = write_zip(&over);
        let dest2 = zpath2.with_file_name("out");
        let (files, notes) = extract_activities(&zpath2, &dest2).unwrap();
        assert!(files.is_empty());
        assert_eq!(notes.len(), 1, "应有一条「太大」的提醒：{notes:?}");
        assert!(notes[0].contains("太大"), "{notes:?}");
    }

    #[test]
    fn 压缩包本体太大就让人自己解压() {
        // 真造一个 1GB 文件不现实，所以直接量边界。
        assert!(!too_big_to_open(1024 * 1024 * 1024));
        assert!(too_big_to_open(1024 * 1024 * 1024 + 1));
    }

    #[test]
    fn 活动文件太多只取前两千个() {
        let data = b"x".as_slice();
        let names: Vec<String> = (0..MAX_ENTRIES + 1)
            .map(|i| format!("f{i:04}.gpx"))
            .collect();
        let files_ref: Vec<(&str, &[u8], bool)> =
            names.iter().map(|n| (n.as_str(), data, false)).collect();
        let zip = build_zip(&files_ref);
        let (_dir, zpath) = write_zip(&zip);
        let dest = zpath.with_file_name("out");

        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert_eq!(files.len(), 2000);
        assert_eq!(notes.len(), 1, "应有一条「太多」的提醒：{notes:?}");
        assert!(notes[0].contains("太多"), "{notes:?}");
    }

    // ---------------------------------------------------------------- 名字

    #[test]
    fn 大写扩展名也认且输出小写() {
        let zip = build_zip(&[
            ("TRACK.GPX", b"a".as_slice(), false),
            ("b.TcX", b"b".as_slice(), false),
            ("c.FIT", b"c".as_slice(), false),
        ]);
        let (_dir, zpath) = write_zip(&zip);
        let dest = zpath.with_file_name("out");
        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert_eq!(files.len(), 3, "{notes:?}");
        let mut exts: Vec<String> = files
            .iter()
            .map(|p| p.extension().unwrap().to_string_lossy().to_string())
            .collect();
        exts.sort();
        assert_eq!(exts, ["fit", "gpx", "tcx"]);
    }

    #[test]
    fn 没有扩展名或别的扩展名都跳过() {
        assert_eq!(activity_ext("readme"), None);
        assert_eq!(activity_ext("a."), None);
        assert_eq!(activity_ext("a.txt"), None);
        assert_eq!(activity_ext("a.gpx.bak"), None);
        assert_eq!(activity_ext("a.gpx").as_deref(), Some("gpx"));
        assert_eq!(activity_ext("x/y/A.GPX").as_deref(), Some("gpx"));
    }

    #[test]
    fn 条目名里的目录穿越落不到外面() {
        let zip = build_zip(&[("../../evil.gpx", b"data".as_slice(), false)]);
        let (_dir, zpath) = write_zip(&zip);
        let dest = zpath.with_file_name("out");
        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert_eq!(files.len(), 1, "{notes:?}");
        assert_eq!(
            std::fs::canonicalize(&files[0]).unwrap(),
            std::fs::canonicalize(dest.join("zip-0001.gpx")).unwrap()
        );
        assert!(!zpath.parent().unwrap().join("evil.gpx").exists());
        assert!(
            !zpath
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("evil.gpx")
                .exists()
        );
    }
}
