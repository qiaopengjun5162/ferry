//! 最小 ZIP 读取器：只干一件事——把压缩包里的活动文件抠出来。
//!
//! 咕咚的「设置 → 备份与恢复 → 导出数据」给的是一个 zip 包，
//! 里面混着轨迹文件和各种说明文件。让人先手动解压再导入，
//! 等于把最麻烦的一步又还回去了，所以这里直接自己读。
//!
//! 只支持实际会遇到的两类：stored（不压缩）和 deflate。
//! 从**中央目录**取尺寸而不是本地头，因为带 data descriptor 的 zip
//! 本地头里的长度是 0，照它读会读到一堆垃圾。

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LOCAL_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

/// 单个条目在中央目录里登记的信息。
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
    let floor = bytes.len().saturating_sub(66_000);
    let mut i = bytes.len().checked_sub(22)?;
    loop {
        if i + 22 <= bytes.len() && bytes[i..i + 4] == EOCD_SIG {
            let comment = u16le(bytes, i + 20) as usize;
            if i + 22 + comment <= bytes.len() {
                return Some(i);
            }
        }
        if i == floor {
            return None;
        }
        i -= 1;
    }
}

/// 列出压缩包里所有条目（不读内容）。
pub fn list(bytes: &[u8]) -> Result<Vec<Entry>> {
    let eocd = find_eocd(bytes).context("这不是有效的 zip（找不到目录尾）")?;
    let total = u16le(bytes, eocd + 10) as usize;
    let cd_size = u32le(bytes, eocd + 12) as usize;
    let cd_off = u32le(bytes, eocd + 16) as usize;
    if cd_off == 0xFFFF_FFFF || cd_size == 0xFFFF_FFFF {
        bail!("这是 zip64 格式，先自己解压再试");
    }
    if cd_off.saturating_add(cd_size) > bytes.len() {
        bail!("压缩包目录区越界，文件可能不完整");
    }

    let mut out = Vec::with_capacity(total.min(4096));
    let mut p = cd_off;
    for _ in 0..total {
        if p + 46 > bytes.len() || bytes[p..p + 4] != CD_SIG {
            break; // 目录坏了就到此为止，已经读到的照用
        }
        let method = u16le(bytes, p + 10);
        let comp_size = u32le(bytes, p + 20) as u64;
        let uncomp_size = u32le(bytes, p + 24) as u64;
        let name_len = u16le(bytes, p + 28) as usize;
        let extra_len = u16le(bytes, p + 30) as usize;
        let comment_len = u16le(bytes, p + 32) as usize;
        let local_off = u32le(bytes, p + 42) as u64;
        if p + 46 + name_len > bytes.len() {
            break;
        }
        let name = String::from_utf8_lossy(&bytes[p + 46..p + 46 + name_len]).to_string();
        out.push(Entry {
            name,
            method,
            comp_size,
            uncomp_size,
            local_off,
        });
        p += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// 读出一个条目的解压后内容。
pub fn read_entry(bytes: &[u8], e: &Entry) -> Result<Vec<u8>> {
    let off = e.local_off as usize;
    if off + 30 > bytes.len() || bytes[off..off + 4] != LOCAL_SIG {
        bail!("压缩包内条目头损坏");
    }
    let name_len = u16le(bytes, off + 26) as usize;
    let extra_len = u16le(bytes, off + 28) as usize;
    let data_start = off + 30 + name_len + extra_len;
    let data_end = data_start
        .checked_add(e.comp_size as usize)
        .context("压缩包条目长度溢出")?;
    if data_end > bytes.len() {
        bail!("压缩包内容被截断");
    }
    let raw = &bytes[data_start..data_end];

    match e.method {
        0 => Ok(raw.to_vec()),
        8 => {
            use std::io::Read;
            let mut out = Vec::with_capacity(e.uncomp_size as usize);
            flate2::read::DeflateDecoder::new(raw).read_to_end(&mut out)?;
            Ok(out)
        }
        m => bail!("不支持的压缩方式 {m}（只认 stored / deflate）"),
    }
}

/// 一个 zip 最多允许塞多大的单文件，防止误读一个几百 MB 的包把内存吃满。
const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
/// 一个 zip 最多解出多少个活动文件。
const MAX_ENTRIES: usize = 2000;

/// 把压缩包里所有 gpx / tcx / fit 解到 `dest`，返回解出来的路径和过程中的提醒。
pub fn extract_activities(zip_path: &Path, dest: &Path) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let meta = std::fs::metadata(zip_path)?;
    if meta.len() > 1024 * 1024 * 1024 {
        bail!("压缩包超过 1GB，先自己解压再试");
    }
    let bytes = std::fs::read(zip_path)?;
    let entries = list(&bytes)?;

    std::fs::create_dir_all(dest)?;
    let mut out = Vec::new();
    let mut notes = Vec::new();
    let mut used: std::collections::HashSet<String> = Default::default();

    for e in entries.iter().filter(|e| is_activity(&e.name)) {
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
        // 中文系统打的包多半是 GBK，这里的名字可能已是乱码；
        // 只用它挑扩展名，文件名统一重排，避免出现一串问号。
        let ext = e
            .name
            .rsplit('.')
            .next()
            .unwrap_or("dat")
            .to_ascii_lowercase();
        let mut stem = format!("zip-{:04}", out.len() + 1);
        while used.contains(&stem) {
            stem.push('_');
        }
        used.insert(stem.clone());
        let path = dest.join(format!("{stem}.{ext}"));
        std::fs::write(&path, data)?;
        out.push(path);
    }
    Ok((out, notes))
}

fn is_activity(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.rsplit('.').next(),
        Some("gpx") | Some("tcx") | Some("fit")
    )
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
        let dir = tempfile::tempdir().unwrap();
        let zpath = dir.path().join("codoon.zip");
        std::fs::write(&zpath, &zip).unwrap();

        let dest = dir.path().join("out");
        let (files, notes) = extract_activities(&zpath, &dest).unwrap();
        assert_eq!(files.len(), 2, "应只解出 gpx 和 tcx");
        assert!(notes.is_empty());
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().any(|n| n.ends_with(".gpx")));
        assert!(names.iter().any(|n| n.ends_with(".tcx")));
        let first = std::fs::read(&files[0]).unwrap();
        assert_eq!(first, gpx, "deflate 解出来的内容要和原文一致");
    }

    #[test]
    fn 不是zip的文件给出人话提示() {
        let dir = tempfile::tempdir().unwrap();
        let zpath = dir.path().join("bad.zip");
        std::fs::write(&zpath, b"i am not a zip").unwrap();
        let err = extract_activities(&zpath, &dir.path().join("out")).unwrap_err();
        assert!(
            format!("{err:#}").contains("zip"),
            "错误信息要能看懂：{err:#}"
        );
    }
}
