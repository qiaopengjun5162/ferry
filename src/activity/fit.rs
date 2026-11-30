//! FIT 编码与解码。
//!
//! 手表只认 `.fit`（Connect 也认 GPX/TCX，但手表不认），所以想「让旧记录
//! 出现在手表的历史里」就必须自己写 FIT。
//!
//! 这里只实现活动文件必需的五种消息：file_id / event / record / lap / session
//! / activity，字段号按官方 profile（21.x），够 Garmin 正常解析。
//! 不引入第三方 FIT 库：协议本身不复杂，自己写反而能控制「缺数据就不写」，
//! 避免编造心率之类的字段。

use super::model::{Activity, SourceKind, Sport, Summary, TrackPoint};
use anyhow::{Result, anyhow};
use chrono::{DateTime, TimeZone, Utc};
use std::path::Path;

/// FIT 纪元：1989-12-31T00:00:00Z
const FIT_EPOCH: i64 = 631_065_600;
const PROFILE_VERSION: u16 = 2100;

fn fit_time(t: DateTime<Utc>) -> u32 {
    (t.timestamp() - FIT_EPOCH).clamp(0, u32::MAX as i64) as u32
}

fn utc(secs: u32) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(FIT_EPOCH + i64::from(secs), 0).single()
}

// ---------------------------------------------------------------- 编码

struct Def {
    local: u8,
    global: u16,
    fields: Vec<(u8, u8, u8)>, // (字段号, 字节数, 基础类型)
}

fn push_def(out: &mut Vec<u8>, d: &Def) {
    out.push(0x40 | d.local);
    out.push(0);
    out.push(0); // 小端
    out.extend_from_slice(&d.global.to_le_bytes());
    out.push(d.fields.len() as u8);
    for (num, size, base) in &d.fields {
        out.push(*num);
        out.push(*size);
        out.push(*base);
    }
}

fn push_data(out: &mut Vec<u8>, local: u8, body: &[u8]) {
    out.push(local);
    out.extend_from_slice(body);
}

const T_U8: u8 = 0x02;
const T_U16: u8 = 0x84;
const T_U32: u8 = 0x86;
const T_S32: u8 = 0x85;
const T_ENUM: u8 = 0x00;
const T_U32Z: u8 = 0x8C;

fn u8_or_invalid(v: Option<u8>) -> u8 {
    v.unwrap_or(0xFF)
}

fn u16_or_invalid(v: Option<u16>) -> u16 {
    v.unwrap_or(0xFFFF)
}

fn u32_or_invalid(v: Option<u32>) -> u32 {
    v.unwrap_or(0xFFFF_FFFF)
}

fn semicircles(deg: Option<f64>) -> i32 {
    match deg {
        Some(d) => (d * (2f64.powi(31)) / 180.0)
            .round()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        None => i32::MAX,
    }
}

pub fn encode(act: &Activity, serial: u32) -> Vec<u8> {
    let mut body: Vec<u8> = Vec::with_capacity(4096 + act.points.len() * 40);
    let start_ts = fit_time(act.start);
    let dur = act.duration_secs();
    let dist_m = act.distance_m();
    let (calories, _) = act.calories_or_estimate();
    let sport = act.sport.fit_sport();
    let sub_sport = act.sport.fit_sub_sport();
    let end_ts = start_ts.saturating_add(dur);

    // file_id
    let file_id = Def {
        local: 0,
        global: 0,
        fields: vec![
            (0, 1, T_ENUM),
            (1, 2, T_U16),
            (2, 2, T_U16),
            (3, 4, T_U32Z),
            (4, 4, T_U32),
        ],
    };
    push_def(&mut body, &file_id);
    let mut b = Vec::new();
    b.push(4); // type = activity
    b.extend_from_slice(&1u16.to_le_bytes()); // manufacturer = garmin
    b.extend_from_slice(&1u16.to_le_bytes()); // product
    b.extend_from_slice(&serial.to_le_bytes());
    b.extend_from_slice(&start_ts.to_le_bytes());
    push_data(&mut body, 0, &b);

    // event: 开始计时（Garmin 用它切分活动）
    let event = Def {
        local: 2,
        global: 21,
        fields: vec![
            (253, 4, T_U32),
            (0, 1, T_ENUM),
            (1, 1, T_ENUM),
            (4, 1, T_U8),
        ],
    };
    push_def(&mut body, &event);
    let mut b = Vec::new();
    b.extend_from_slice(&start_ts.to_le_bytes());
    b.push(0); // event = timer
    b.push(0); // event_type = start
    b.push(0);
    push_data(&mut body, 2, &b);

    // record
    let record = Def {
        local: 1,
        global: 20,
        fields: vec![
            (253, 4, T_U32),
            (0, 4, T_S32),
            (1, 4, T_S32),
            (3, 1, T_U8),
            (4, 1, T_U8),
            (5, 4, T_U32),
            (73, 4, T_U32),
            (78, 4, T_U32),
        ],
    };
    push_def(&mut body, &record);
    let mut last_ts = start_ts;
    for p in &act.points {
        let Some(t) = p.time else { continue };
        let ts = fit_time(t);
        last_ts = last_ts.max(ts);
        let mut b = Vec::with_capacity(24);
        b.extend_from_slice(&ts.to_le_bytes());
        b.extend_from_slice(&semicircles(p.lat).to_le_bytes());
        b.extend_from_slice(&semicircles(p.lon).to_le_bytes());
        b.push(u8_or_invalid(p.heart_rate));
        b.push(u8_or_invalid(p.cadence));
        b.extend_from_slice(
            &u32_or_invalid(
                p.distance
                    .map(|d| (d * 100.0).round().clamp(0.0, 4.2e9) as u32),
            )
            .to_le_bytes(),
        );
        b.extend_from_slice(
            &u32_or_invalid(
                p.speed
                    .map(|s| (s * 1000.0).round().clamp(0.0, 4.2e9) as u32),
            )
            .to_le_bytes(),
        );
        b.extend_from_slice(
            &u32_or_invalid(
                p.altitude
                    .map(|a| ((a + 500.0) * 5.0).round().clamp(0.0, 4.2e9) as u32),
            )
            .to_le_bytes(),
        );
        push_data(&mut body, 1, &b);
    }

    // event: 停止计时
    let mut b = Vec::new();
    b.extend_from_slice(&end_ts.to_le_bytes());
    b.push(0);
    b.push(1); // stop
    b.push(0);
    push_data(&mut body, 2, &b);

    // lap
    let lap = Def {
        local: 3,
        global: 19,
        fields: vec![
            (253, 4, T_U32),
            (2, 4, T_U32),
            (7, 4, T_U32),
            (8, 4, T_U32),
            (9, 4, T_U32),
            (11, 2, T_U16),
            (25, 1, T_ENUM),
        ],
    };
    push_def(&mut body, &lap);
    let mut b = Vec::new();
    b.extend_from_slice(&end_ts.to_le_bytes());
    b.extend_from_slice(&start_ts.to_le_bytes());
    b.extend_from_slice(&(dur * 1000).to_le_bytes());
    b.extend_from_slice(&(dur * 1000).to_le_bytes());
    b.extend_from_slice(&((dist_m * 100.0).round().clamp(0.0, 4.2e9) as u32).to_le_bytes());
    b.extend_from_slice(
        &u16_or_invalid(Some(calories.min(u32::from(u16::MAX)) as u16)).to_le_bytes(),
    );
    b.push(sub_sport);
    push_data(&mut body, 3, &b);

    // session
    let session = Def {
        local: 4,
        global: 18,
        fields: vec![
            (253, 4, T_U32),
            (2, 4, T_U32),
            (5, 1, T_ENUM),
            (6, 1, T_ENUM),
            (7, 4, T_U32),
            (8, 4, T_U32),
            (9, 4, T_U32),
            (11, 2, T_U16),
            (16, 1, T_U8),
            (17, 1, T_U8),
            (18, 1, T_U8),
            (26, 2, T_U16),
            (28, 1, T_ENUM),
            (124, 4, T_U32),
            (125, 4, T_U32),
        ],
    };
    push_def(&mut body, &session);
    let avg_speed = if dur > 0 {
        dist_m / f64::from(dur)
    } else {
        0.0
    };
    let mut b = Vec::new();
    b.extend_from_slice(&end_ts.to_le_bytes());
    b.extend_from_slice(&start_ts.to_le_bytes());
    b.push(sport);
    b.push(sub_sport);
    b.extend_from_slice(&(dur * 1000).to_le_bytes());
    b.extend_from_slice(&(dur * 1000).to_le_bytes());
    b.extend_from_slice(&((dist_m * 100.0).round().clamp(0.0, 4.2e9) as u32).to_le_bytes());
    b.extend_from_slice(
        &u16_or_invalid(Some(calories.min(u32::from(u16::MAX)) as u16)).to_le_bytes(),
    );
    b.push(u8_or_invalid(act.avg_heart_rate()));
    b.push(u8_or_invalid(act.max_heart_rate()));
    b.push(u8_or_invalid(act.avg_cadence()));
    b.extend_from_slice(&1u16.to_le_bytes()); // num_laps
    b.push(0); // trigger = activity_end
    b.extend_from_slice(&((avg_speed * 1000.0).round().clamp(0.0, 4.2e9) as u32).to_le_bytes());
    b.extend_from_slice(
        &u32_or_invalid(
            act.points
                .iter()
                .filter_map(|p| p.speed)
                .fold(None, |acc: Option<f64>, s| {
                    Some(acc.map_or(s, |a| a.max(s)))
                })
                .map(|s| (s * 1000.0).round() as u32),
        )
        .to_le_bytes(),
    );
    push_data(&mut body, 4, &b);

    // activity（整个文件的收尾）
    let activity = Def {
        local: 5,
        global: 34,
        fields: vec![
            (253, 4, T_U32),
            (0, 4, T_U32),
            (1, 2, T_U16),
            (2, 1, T_ENUM),
            (3, 1, T_ENUM),
            (4, 1, T_ENUM),
        ],
    };
    push_def(&mut body, &activity);
    let mut b = Vec::new();
    b.extend_from_slice(&end_ts.to_le_bytes());
    b.extend_from_slice(&(dur * 1000).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // num_sessions
    b.push(0); // type = manual
    b.push(26); // event = activity
    b.push(1); // event_type = stop
    push_data(&mut body, 5, &b);

    // 拼文件头
    let mut out = Vec::with_capacity(body.len() + 16);
    out.push(14); // 头长度
    out.push(0x20); // 协议 2.0
    out.extend_from_slice(&PROFILE_VERSION.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(b".FIT");
    let header_crc = crc16(&out);
    out.extend_from_slice(&header_crc.to_le_bytes());
    out.extend_from_slice(&body);
    let file_crc = crc16(&out);
    out.extend_from_slice(&file_crc.to_le_bytes());
    out
}

/// FIT 的 CRC-16（多项式 0x8005 反射形式，初值 0）。
fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

// ---------------------------------------------------------------- 解码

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

    // 本地区块号 -> 消息定义（偏移已算好）
    let mut defs: std::collections::HashMap<u8, MessageDef> = Default::default();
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
            defs.insert(hdr & 0x0F, def);
            continue;
        }
        let Some(def) = defs.get(&(hdr & 0x0F)) else {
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
fn read_num(bytes: &[u8], base: u8) -> Option<f64> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample() -> Activity {
        let start = DateTime::parse_from_rfc3339("2026-11-01T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut a = Activity::new(
            start,
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from("x.gpx"),
        );
        a.points = vec![
            TrackPoint {
                time: Some(start),
                lat: Some(39.9),
                lon: Some(116.4),
                altitude: Some(45.0),
                distance: Some(0.0),
                heart_rate: Some(140),
                cadence: Some(168),
                speed: Some(2.8),
            },
            TrackPoint {
                time: Some(start + chrono::Duration::seconds(300)),
                lat: Some(39.909),
                lon: Some(116.4),
                altitude: Some(48.0),
                distance: Some(1000.0),
                heart_rate: Some(155),
                cadence: Some(172),
                speed: Some(3.3),
            },
        ];
        a
    }

    #[test]
    fn header_and_crc_are_valid() {
        let bytes = encode(&sample(), 12345);
        assert_eq!(bytes[0], 14);
        assert_eq!(&bytes[8..12], b".FIT");
        let header_size = bytes[0] as usize;
        let data_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        assert_eq!(bytes.len(), header_size + data_size + 2);
        let body_crc = u16::from_le_bytes([bytes[bytes.len() - 2], bytes[bytes.len() - 1]]);
        assert_eq!(crc16(&bytes[..bytes.len() - 2]), body_crc);
    }

    #[test]
    fn roundtrip_preserves_activity() {
        let a = sample();
        let bytes = encode(&a, 1);
        let back = parse_bytes(&bytes, &PathBuf::from("t.fit"))
            .unwrap()
            .remove(0);
        assert_eq!(back.start, a.start);
        assert_eq!(back.sport, Sport::Running);
        assert_eq!(back.points.len(), 2);
        assert_eq!(back.points[1].heart_rate, Some(155));
        assert!((back.distance_m() - 1000.0).abs() < 1.0);
        assert!((back.points[0].lat.unwrap() - 39.9).abs() < 1e-6);
        assert_eq!(back.duration_secs(), 300);
    }

    #[test]
    fn corrupted_file_crc_is_rejected() {
        // 官方 SDK 默认 enable_crc_check=True，损坏的文件不该被静默读成活动。
        let mut bytes = encode(&sample(), 1);
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01; // 掀掉文件 CRC 的一个 bit
        let dir = std::path::PathBuf::from("bad.fit");
        assert!(parse_bytes(&bytes, &dir).is_err());
    }

    #[test]
    fn truncated_fit_file_is_rejected() {
        // 官方 check_integrity 要求 header + data + CRC 都在，截断文件不能当成功。
        let bytes = encode(&sample(), 1);
        let cut = bytes.len() - 10; // 砍掉尾部数据 + CRC
        let dir = std::path::PathBuf::from("truncated.fit");
        assert!(parse_bytes(&bytes[..cut], &dir).is_err());
    }

    /// 手工造一个只含 record + session 定义的最小 FIT。
    /// 字段字节由调用方写死，不经过 encode 的换算——专门用来守 parse 的单位换算。
    fn fit_with_raw_records(
        record_fields: &[(u8, Vec<u8>)],
        session_fields: &[(u8, Vec<u8>)],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        // record (global=20) 定义：字段号 -> (base)。字节数取 data 实际长度。
        let rec_def: Vec<(u8, u8, u8)> = record_fields
            .iter()
            .map(|(n, v)| (*n, v.len() as u8, T_U32))
            .collect();
        push_def(
            &mut body,
            &Def {
                local: 0,
                global: 20,
                fields: rec_def,
            },
        );
        let mut rb = Vec::new();
        for (_, v) in record_fields {
            rb.extend_from_slice(v);
        }
        push_data(&mut body, 0, &rb);

        // session (global=18)：sport/sub_sport 用 enum 单字节，其余 u32。
        let sess_def: Vec<(u8, u8, u8)> = session_fields
            .iter()
            .map(|(n, v)| {
                (
                    *n,
                    v.len() as u8,
                    if *n == 5 || *n == 6 { T_ENUM } else { T_U32 },
                )
            })
            .collect();
        push_def(
            &mut body,
            &Def {
                local: 1,
                global: 18,
                fields: sess_def,
            },
        );
        let mut sb = Vec::new();
        for (_, v) in session_fields {
            sb.extend_from_slice(v);
        }
        push_data(&mut body, 1, &sb);

        wrap_body(&body)
    }

    /// 给一段 FIT body 套上 14 字节文件头 + 两处 CRC。手工造样本的测试都走它，
    /// 免得每个测试各写一遍头、漏了 CRC 校验又变成「自己人验自己人」。
    fn wrap_body(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(14);
        out.push(0x20);
        out.extend_from_slice(&PROFILE_VERSION.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(b".FIT");
        let hcrc = crc16(&out);
        out.extend_from_slice(&hcrc.to_le_bytes());
        out.extend_from_slice(body);
        let fcrc = crc16(&out);
        out.extend_from_slice(&fcrc.to_le_bytes());
        out
    }

    #[test]
    fn 不是fit和坏头要说清是哪一种() {
        // 报错要能指向下一步：一个是「你给错文件了」，一个是「文件头坏了」。
        // 以前这两个判断用 || 连在一起，改成 && 也照样「报错了」，但文案会跑偏。
        let garbage = vec![0u8; 20];
        let e1 = parse_bytes(&garbage, &PathBuf::from("g.fit"))
            .unwrap_err()
            .to_string();
        assert!(e1.contains("不是 FIT"), "喂错文件要说不是 FIT：{e1}");

        // magic 对、长度够，但 header_size 不是 12/14
        let mut bad_header = vec![13u8, 0x10, 0, 0, 4, 0, 0, 0];
        bad_header.extend_from_slice(b".FIT");
        bad_header.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let e2 = parse_bytes(&bad_header, &PathBuf::from("bad.fit"))
            .unwrap_err()
            .to_string();
        assert!(e2.contains("文件头"), "头长度不合法要说文件头：{e2}");
    }

    #[test]
    fn 从文件路径读也走同一套校验() {
        // parse_path 是真正被 CLI 调用的入口（读盘 → 解析），以前一条测试都没有，
        // 变异测试把它整个换成 `Ok(vec![])` 都没人叫——等于文件读坏了也报成功。
        let mut body = Vec::new();
        push_def(
            &mut body,
            &Def {
                local: 0,
                global: 20,
                fields: vec![(253, 4, T_U32), (5, 4, T_U32)],
            },
        );
        let mut rb = Vec::new();
        rb.extend_from_slice(&3600u32.to_le_bytes());
        rb.extend_from_slice(&100u32.to_le_bytes());
        push_data(&mut body, 0, &rb);

        let path = std::env::temp_dir().join(format!("ferry-fit-{}.fit", std::process::id()));
        std::fs::write(&path, wrap_body(&body)).unwrap();
        let act = parse_path(&path).unwrap().remove(0);
        std::fs::remove_file(&path).ok();
        assert_eq!(act.points.len(), 1, "读盘这条路不能悄悄返回空");

        // 文件不存在要报错，不能当成「没有数据」混过去。
        let missing = std::env::temp_dir().join("ferry-fit-不存在.fit");
        assert!(parse_path(&missing).is_err());
    }

    #[test]
    fn 只有session没有轨迹点也能读() {
        // 有些导出只有概要（session），没有逐点 record。距离不是 0 就算有数据，
        // 不能因为「点数 == 0」把它整份判成空的。
        let mut body = Vec::new();
        push_def(
            &mut body,
            &Def {
                local: 0,
                global: 18,
                fields: vec![(5, 1, T_ENUM), (2, 4, T_U32), (8, 4, T_U32), (9, 4, T_U32)],
            },
        );
        let mut sb = Vec::new();
        sb.push(1); // sport = running
        sb.extend_from_slice(&3600u32.to_le_bytes()); // 开始时间
        sb.extend_from_slice(&605_000u32.to_le_bytes()); // 605 s
        sb.extend_from_slice(&500_000u32.to_le_bytes()); // 5000 m
        push_data(&mut body, 0, &sb);

        let act = parse_bytes(&wrap_body(&body), &PathBuf::from("sessiononly.fit"))
            .unwrap()
            .remove(0);
        assert!(act.points.is_empty());
        assert_eq!(act.sport, Sport::Running);
        assert!((act.summary.distance_m.unwrap() - 5000.0).abs() < 0.01);
        assert_eq!(act.summary.duration_secs, Some(605));
    }

    #[test]
    fn 十二字节头的fit也能读() {
        // FIT 规范允许 12 或 14 字节文件头：12 字节版没有头 CRC，只有文件 CRC。
        // 不少设备就写 12 字节头。以前所有样本都是 14 字节，这条分支等于没测过
        //（变异测试里把 `header_size == 14` 取反、把 12/14 的白名单改坏都无人叫）。
        let mut body = Vec::new();
        push_def(
            &mut body,
            &Def {
                local: 0,
                global: 20,
                fields: vec![(253, 4, T_U32), (5, 4, T_U32)],
            },
        );
        let mut rb = Vec::new();
        rb.extend_from_slice(&3600u32.to_le_bytes());
        rb.extend_from_slice(&12345u32.to_le_bytes()); // 123.45 m
        push_data(&mut body, 0, &rb);

        let mut out = Vec::new();
        out.push(12); // 头长 12：没有 header CRC 那两字节
        out.push(0x10);
        out.extend_from_slice(&PROFILE_VERSION.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(b".FIT");
        out.extend_from_slice(&body);
        let fcrc = crc16(&out);
        out.extend_from_slice(&fcrc.to_le_bytes());

        let act = parse_bytes(&out, &PathBuf::from("h12.fit"))
            .unwrap()
            .remove(0);
        assert_eq!(act.points.len(), 1);
        assert!(
            (act.points[0].distance.unwrap() - 123.45).abs() < 0.01,
            "12 字节头也要按同样的字段布局解码"
        );
    }

    #[test]
    fn 只有轨迹没有session也能读出来() {
        // 记录中途断电、或者从别处裁出来的 FIT，常常只有 record 没有 session。
        // 「没有摘要距离」不等于「没有数据」——不能把整份文件判成空的。
        let mut body = Vec::new();
        push_def(
            &mut body,
            &Def {
                local: 0,
                global: 20,
                fields: vec![(253, 4, T_U32), (5, 4, T_U32)],
            },
        );
        let mut rb = Vec::new();
        rb.extend_from_slice(&3600u32.to_le_bytes());
        rb.extend_from_slice(&100u32.to_le_bytes()); // 1.00 m
        push_data(&mut body, 0, &rb);

        let act = parse_bytes(&wrap_body(&body), &PathBuf::from("recordonly.fit"))
            .unwrap()
            .remove(0);
        assert_eq!(act.points.len(), 1);
        assert!((act.points[0].distance.unwrap() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn 压缩时间戳记录会明确报错而不是静默读错() {
        // 以前这里只跳 1 个字节，后面的字段数据被当成下一条消息头继续读——
        // 表面成功，实际轨迹是错的。指针只能停在「明确报错」上。
        let mut body = Vec::new();
        push_def(
            &mut body,
            &Def {
                local: 0,
                global: 20,
                fields: vec![(253, 4, T_U32)],
            },
        );
        body.push(0x80); // 压缩时间戳头：bit7 = 1，local = 0
        body.extend_from_slice(&3600u32.to_le_bytes());
        let bytes = wrap_body(&body);

        let err = parse_bytes(&bytes, &PathBuf::from("compressed.fit"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("压缩时间戳"),
            "应明确说不会读，而不是读出一堆错数据：{err}"
        );
    }

    #[test]
    fn 损坏的fit只会报错不会panic() {
        // 从手表拷出来的 FIT 真会缺字节/写坏。CRC 挡掉一部分，但「内容坏了、
        // CRC 对得上」的文件同样存在（比如设备自己算错）。这种输入必须只报错，
        // 不能 index out of range 把 CLI 崩掉。固定 LCG，结果可复现。
        let bytes = fit_with_raw_records(
            &[
                (253, 3600u32.to_le_bytes().to_vec()),
                (0, (1i32 << 30).to_le_bytes().to_vec()),
                (5, 12345u32.to_le_bytes().to_vec()),
            ],
            &[(5, vec![1]), (8, 605000u32.to_le_bytes().to_vec())],
        );
        let header_size = bytes[0] as usize;
        let data_end =
            header_size + u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        assert!(data_end + 2 <= bytes.len());
        let span = data_end - header_size;
        assert!(span > 0, "样本 body 不能是空的");

        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..3000 {
            let mut b = bytes.clone();
            let flips = (seed % 6 + 1) as usize;
            for _ in 0..flips {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let pos = header_size + (seed as usize >> 33) % span;
                b[pos] ^= 1 << ((seed >> 17) % 8);
            }
            // 补回 CRC：让「内容坏、CRC 对」这类文件也真正走到底，而不是被 CRC 提前挡住。
            let fcrc = crc16(&b[..data_end]);
            b[data_end..data_end + 2].copy_from_slice(&fcrc.to_le_bytes());
            // 只要不 panic就行：Ok 或 Err 都算合理结果
            let _ = parse_bytes(&b, &PathBuf::from("fuzz.fit"));
        }
    }

    #[test]
    fn 解码换算常量按fit协议不是自产自销() {
        // 变异测试曾把 /100 改成 *100、180/2^31 改坏，roundtrip 测试照样绿
        // （编码解码共用同一常量）。这里字段字节写死，换算错了断言必红。
        let ts = 3600u32.to_le_bytes().to_vec(); // FIT 纪元 + 1 小时
        let lat = (1i32 << 30).to_le_bytes().to_vec(); // 2^30 semicircles = 90°
        let lon = (1i32 << 29).to_le_bytes().to_vec(); // 2^29 semicircles = 45°
        let bytes = fit_with_raw_records(
            &[
                (253, ts),
                (0, lat),
                (1, lon),
                (5, 12345u32.to_le_bytes().to_vec()), // 12345 cm = 123.45 m
                (73, 2800u32.to_le_bytes().to_vec()), // 2800 mm/s = 2.8 m/s
                (78, 3000u32.to_le_bytes().to_vec()), // 3000/5 - 500 = 100 m
            ],
            &[
                (5, vec![1]),                          // sport = running
                (6, vec![4]),                          // sub_sport = trail → TrailRunning
                (8, 605000u32.to_le_bytes().to_vec()), // 605 s
                (9, 12345u32.to_le_bytes().to_vec()),  // 123.45 m
            ],
        );
        let act = parse_bytes(&bytes, &PathBuf::from("raw.fit"))
            .unwrap()
            .remove(0);
        let p = &act.points[0];
        assert!(
            (p.lat.unwrap() - 90.0).abs() < 1e-6,
            "semicircles→度是 180/2^31"
        );
        assert!((p.lon.unwrap() - 45.0).abs() < 1e-6);
        assert!(
            (p.distance.unwrap() - 123.45).abs() < 0.01,
            "距离字节是厘米"
        );
        assert!((p.speed.unwrap() - 2.8).abs() < 1e-6, "速度字节是 mm/s");
        assert!(
            (p.altitude.unwrap() - 100.0).abs() < 1e-6,
            "高度是 raw/5-500"
        );
        assert_eq!(act.sport, Sport::TrailRunning, "running + sub 4 = 越野跑");
        assert_eq!(act.duration_secs(), 605, "duration 字节是毫秒");
    }

    #[test]
    fn crc16_符合标准向量() {
        // CRC-16/ARC（多项式 0xA001 反射、初值 0）的标准校验向量：
        // "123456789" -> 0xBB3D。写死标准值，算法内部改一位就红。
        // 之前 crc16 的 ^= / >> / & 变异全漏网，因为 encode 和 parse 共用它。
        assert_eq!(crc16(b"123456789"), 0xBB3D);
        assert_eq!(crc16(b""), 0x0000);
    }

    #[test]
    fn read_num_每个基础类型都按协议解码() {
        // FIT 基础类型是协议硬规范（uint8=0x02, sint8=0x01, uint16=0x84,
        // sint16=0x83, sint32=0x85, uint32=0x86/0x8C）。变异测试发现这几条
        // match arm 删掉都没测试叫——它们负责读真实手表导出的 FIT，不能裸奔。
        // 每种类型测正常值 + invalid 哨兵（各类型的 MAX）。
        assert_eq!(read_num(&[42], 0x00), Some(42.0)); // enum
        assert_eq!(read_num(&[0xFF], 0x00), None); // enum invalid
        assert_eq!(read_num(&[42], 0x02), Some(42.0)); // uint8
        assert_eq!(read_num(&[0xFF], 0x02), None); // uint8 invalid
        assert_eq!(read_num(&[0xFE], 0x01), Some(-2.0)); // sint8 = -2
        assert_eq!(read_num(&[0x7F], 0x01), None); // sint8 invalid
        assert_eq!(read_num(&[0xFE, 0xFF], 0x83), Some(-2.0)); // sint16 = -2
        assert_eq!(read_num(&[0xFF, 0x7F], 0x83), None); // sint16 invalid
        assert_eq!(read_num(&[0x2A, 0x00], 0x84), Some(42.0)); // uint16
        assert_eq!(read_num(&[0xFF, 0xFF], 0x84), None); // uint16 invalid
        assert_eq!(read_num(&[0x2A, 0x00], 0x8B), Some(42.0)); // uint16z
        assert_eq!(read_num(&[0xFF, 0xFF], 0x8B), None); // uint16z invalid
        assert_eq!(read_num(&[0xFE, 0xFF, 0xFF, 0xFF], 0x85), Some(-2.0)); // sint32
        assert_eq!(read_num(&[0xFF, 0xFF, 0xFF, 0x7F], 0x85), None); // sint32 invalid
        assert_eq!(read_num(&[0x2A, 0, 0, 0], 0x86), Some(42.0)); // uint32
        assert_eq!(read_num(&[0xFF, 0xFF, 0xFF, 0xFF], 0x86), None); // uint32 invalid
        assert_eq!(read_num(&[0x2A, 0, 0, 0], 0x8C), Some(42.0)); // uint32z
        assert_eq!(read_num(&[0xFF, 0xFF, 0xFF, 0xFF], 0x8C), None); // uint32z invalid
        assert_eq!(read_num(&[0x00], 0x99), None); // 未知类型不猜
    }

    #[test]
    fn treadmill_without_gps_still_encodes() {
        let start = Utc::now();
        let mut a = Activity::new(
            start,
            Sport::TreadmillRunning,
            SourceKind::Tcx,
            PathBuf::from("x.tcx"),
        );
        a.summary.duration_secs = Some(600);
        a.summary.distance_m = Some(2000.0);
        a.points = vec![TrackPoint {
            time: Some(start),
            heart_rate: Some(130),
            ..Default::default()
        }];
        let bytes = encode(&a, 7);
        let back = parse_bytes(&bytes, &PathBuf::from("t.fit"))
            .unwrap()
            .remove(0);
        assert_eq!(back.sport, Sport::TreadmillRunning);
        assert!((back.distance_m() - 2000.0).abs() < 1.0);
    }
}
