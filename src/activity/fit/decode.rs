//! FIT 解码：把手表导出的 `.fit` 读成统一活动模型。
//!
//! 两条原则：
//! 1. **不认识的记录宁可报错，不要猜。** 压缩时间戳记录直接报错让用户改导
//!    TCX——以前只跳 1 个字节，后面的字段被当成消息头继续读，结果「成功」但
//!    轨迹是错的。
//! 2. **长度以文件里实际写的字节为准，不信定义里的 base。** 坏文件完全可能
//!    给出「base 说 uint32、size 只给 1 字节」，那种输入只能报错，不能 panic。

use super::super::model::{Activity, SourceKind, Sport, Summary, TrackPoint};
use super::{crc16, utc};
use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use std::path::Path;

/// 一条定义消息的预处理结果。
///
/// FIT 的定义消息本来就把「字段顺序 + 每个字段多长」写清楚了。以前每条数据
/// 消息都重建一个 HashMap 再往里塞，等于每秒钟的点都付一次哈希和分配。
/// 这里在读到定义时就把偏移算好：数据消息只切一次 slice，按偏移取值。
struct MessageDef {
    global: u16,
    /// 这条消息的字段总长度，用来跳过不认识的消息。
    len: usize,
    /// 只留我们真正要读的字段：(字段号, 消息内偏移, 长度, 基类型)。
    wanted: Vec<(u8, usize, u8, u8)>,
}

/// 这些字段我们才要，其余一概不读。加新字段记得同时在这个表和下面的
/// `match global` 里加，否则解析出来永远是 None。
fn wanted_field(global: u16, num: u8) -> bool {
    match global {
        // record
        20 => matches!(num, 0 | 1 | 3 | 4 | 5 | 73 | 78 | 253),
        // session
        18 => matches!(num, 2 | 5 | 6 | 8 | 9 | 11 | 16 | 17),
        _ => false,
    }
}

pub fn parse_path(path: &Path) -> Result<Vec<Activity>> {
    let bytes = std::fs::read(path)?;
    parse_bytes(&bytes, path)
}

pub fn parse_bytes(bytes: &[u8], path: &Path) -> Result<Vec<Activity>> {
    if bytes.len() < 14 || bytes.get(8..12) != Some(b".FIT".as_slice()) {
        return Err(anyhow!("不是 FIT 文件"));
    }
    let header_size = bytes[0] as usize;
    if (header_size != 12 && header_size != 14) || bytes.len() < header_size + 2 {
        return Err(anyhow!("FIT 文件头不完整"));
    }
    let data_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let data_end = header_size + data_size;
    // 和官方 check_integrity 一样：头 + 数据 + 2 字节 CRC 必须都在。
    // 文件可以比这更长（串联的 FIT），但不能更短——截断文件不能静默读下去。
    if data_end.saturating_add(2) > bytes.len() {
        return Err(anyhow!("FIT 文件被截断"));
    }
    // 14 字节头的前 12 字节另有头 CRC。
    if header_size == 14 {
        let header_crc = crc16(&bytes[..12]);
        let stored = u16::from_le_bytes([bytes[12], bytes[13]]);
        if header_crc != stored {
            return Err(anyhow!("FIT 文件头 CRC 不匹配"));
        }
    }
    // 官方 read() 默认 enable_crc_check=True：整段（头 + 数据）算 CRC，
    // 与紧随其后的 2 字节比对。不匹配说明文件坏了，不能当成活动读出来。
    let file_crc = crc16(&bytes[..data_end]);
    let stored_crc = u16::from_le_bytes([bytes[data_end], bytes[data_end + 1]]);
    if file_crc != stored_crc {
        return Err(anyhow!("FIT 文件 CRC 不匹配，文件可能已损坏"));
    }
    let data = &bytes[header_size..data_end];

    // 本地区块号（local）在 FIT 头里只有 4 bit，就是 0..=15。用定长数组直接
    // 下标取：不用哈希、不用分配，代码也比 HashMap 短一截。
    //
    // 别把这条写成性能优化——`just bench-fit` 实测和 HashMap 版差在噪声内
    // （5 万点 5.5~6.0 ms 来回跳）。真正的理由是「只有 16 个槽位，就不该用
    // 需要哈希的东西」，顺手少一行 import。
    let mut defs: [Option<MessageDef>; 16] = Default::default();
    let mut points: Vec<TrackPoint> = Vec::new();
    let mut start: Option<DateTime<Utc>> = None;
    let mut sport = Sport::Other;
    let mut summary = Summary::default();

    let mut i = 0usize;
    while i < data.len() {
        let hdr = data[i];
        if hdr & 0x80 != 0 {
            // 压缩时间戳记录：用手表在高频记录时省空间。官方 Python SDK 也是直接
            // raise，不解这条。以前这里只跳 1 个字节，后面的字段数据会被当成下一条
            // 消息的头继续读——那不是「跳过」，是静默读出一堆错数据。
            // 宁可明确报错，也不能把错的轨迹当成一场跑步写进表里。
            return Err(anyhow!(
                "这个 FIT 用了压缩时间戳记录，Ferry 还不会读（佳明官方 SDK 同样不支持）。\
                 去 Connect 网页把这场导出成 TCX，再导进来。"
            ));
        }
        i += 1;
        if hdr & 0x40 != 0 {
            if i + 5 > data.len() {
                break;
            }
            // 定义消息：保留字节 + 架构字节 + global 号(u16) + 字段数
            let global = u16::from_le_bytes([data[i + 2], data[i + 3]]);
            let n = data[i + 4] as usize;
            i += 5;
            // 所有定义都记下来（不只是我们关心的那几种）：
            // 不认识的消息也要靠它算出字段总长度，否则后面的消息会错位。
            let mut def = MessageDef {
                global,
                len: 0,
                wanted: Vec::new(),
            };
            for _ in 0..n {
                if i + 3 > data.len() {
                    break;
                }
                let (num, size, base) = (data[i], data[i + 1], data[i + 2]);
                if wanted_field(global, num) {
                    def.wanted.push((num, def.len, size, base));
                }
                def.len += usize::from(size);
                i += 3;
            }
            defs[usize::from(hdr & 0x0F)] = Some(def);
            continue;
        }
        let Some(def) = defs[usize::from(hdr & 0x0F)].as_ref() else {
            continue; // 没定义过就跳过
        };
        // 定义说这条要 len 字节，剩下的不够就到此为止（CRC 已保证正常文件不会这样）。
        if i + def.len > data.len() {
            break;
        }
        let body = &data[i..i + def.len];
        i += def.len;
        // 偏移是定义时算好的：最多 8 个字段线性扫一遍，不哈希、不分配。
        let get = |num: u8| -> Option<f64> {
            def.wanted
                .iter()
                .find(|(n, ..)| *n == num)
                .and_then(|(_, off, size, base)| {
                    read_num(body.get(*off..off + usize::from(*size))?, *base)
                })
        };
        // 只关心有定义的几种消息；其余（如 file_id）跳过
        match def.global {
            20 => {
                let p = TrackPoint {
                    time: get(253).map(|v| v as u32).and_then(utc),
                    lat: get(0).map(|v| v * 180.0 / 2f64.powi(31)),
                    lon: get(1).map(|v| v * 180.0 / 2f64.powi(31)),
                    altitude: get(78).map(|v| v / 5.0 - 500.0),
                    distance: get(5).map(|v| v / 100.0),
                    heart_rate: get(3).map(|v| v as u8),
                    cadence: get(4).map(|v| v as u8),
                    speed: get(73).map(|v| v / 1000.0),
                };
                if p.time.is_some() {
                    points.push(p);
                }
            }
            18 => {
                let base = get(5)
                    .map(|v| Sport::from_fit(v as u8))
                    .unwrap_or(Sport::Other);
                let sub = get(6).map(|v| v as u8).unwrap_or(0);
                sport = match (base, sub) {
                    (Sport::Running, 2) => Sport::TreadmillRunning,
                    (Sport::Running, 4) => Sport::TrailRunning,
                    _ => base,
                };
                if let Some(t) = get(2).and_then(|v| utc(v as u32)) {
                    start = start.or(Some(t));
                }
                summary.duration_secs = get(8).map(|v| (v / 1000.0).round() as u32);
                summary.distance_m = get(9).map(|v| v / 100.0);
                summary.calories = get(11).map(|v| v as u32);
                summary.avg_heart_rate = get(16).map(|v| v as u8);
                summary.max_heart_rate = get(17).map(|v| v as u8);
            }
            _ => {}
        }
    }

    if points.is_empty() && summary.distance_m.unwrap_or(0.0) == 0.0 {
        return Err(anyhow!("FIT 里没有可用的运动数据"));
    }
    points.sort_by_key(|p| p.time);
    let start = start
        .or_else(|| points.iter().find_map(|p| p.time))
        .ok_or_else(|| anyhow!("FIT 里没有开始时间"))?;

    let mut act = Activity::new(start, sport, SourceKind::Fit, path.to_path_buf());
    act.points = points;
    act.summary = summary;
    Ok(vec![act])
}

/// 基类型判个大概：只用来在解码时区分「压缩记录」之类，不做严格校验。
///
/// 注意：**长度以实际字节为准，不信定义里写的 base**。`size` 和 `base` 都是
/// 文件自己写的，坏文件（或非标设备）完全可能给出「base 说 uint32、size 只给
/// 1 字节」的组合。以前这里直接 `bytes[1]` / `bytes[3]`，这种文件会让 CLI
/// panic（2026-11-30 用随机损坏的 FIT 测出来的）。取不到按无效值处理。
pub(super) fn read_num(bytes: &[u8], base: u8) -> Option<f64> {
    match base {
        0x00 | 0x02 | 0x0A => {
            let v = take::<1>(bytes)?[0];
            if v == 0xFF { None } else { Some(f64::from(v)) }
        }
        0x01 => {
            let v = take::<1>(bytes)?[0] as i8;
            if v == i8::MAX {
                None
            } else {
                Some(f64::from(v))
            }
        }
        0x83 => {
            let v = i16::from_le_bytes(take::<2>(bytes)?);
            if v == i16::MAX {
                None
            } else {
                Some(f64::from(v))
            }
        }
        0x84 | 0x8B => {
            let v = u16::from_le_bytes(take::<2>(bytes)?);
            if v == u16::MAX {
                None
            } else {
                Some(f64::from(v))
            }
        }
        0x85 => {
            let v = i32::from_le_bytes(take::<4>(bytes)?);
            if v == i32::MAX {
                None
            } else {
                Some(f64::from(v))
            }
        }
        0x86 | 0x8C => {
            let v = u32::from_le_bytes(take::<4>(bytes)?);
            if v == u32::MAX {
                None
            } else {
                Some(f64::from(v))
            }
        }
        _ => None,
    }
}

/// 取前 N 个字节；不够就是 None，绝不越界。
fn take<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
    bytes.get(..N)?.try_into().ok()
}
