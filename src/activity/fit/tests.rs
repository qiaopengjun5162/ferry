//! FIT 编解码的测试。
//!
//! 分两类，缺一不可：
//!
//! - **roundtrip**（encode → parse）：验证「写进去还能原样读回来」。
//! - **字节级独立样本**：不经过自己的另一半，直接按协议断言数值。
//!   编码解码共用同一套常量，把 `/100` 改成 `*100` 两边一起错，
//!   roundtrip 照样绿——常量改错了会不会红，是这两类测试的分界线。
//!
//! `data_messages()` 是这里唯一的「第二解码器」：只解结构、不做换算。
//! **别把它改写成调用 `parse_bytes`**，那样这个文件就只剩自产自销了。

use super::super::model::{Activity, SourceKind, Sport, TrackPoint};
use super::decode::read_num;
use super::encode::{Def, T_ENUM, T_U32, push_data, push_def};
use super::*;
use chrono::{DateTime, TimeZone, Utc};
use std::collections::HashMap;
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

/// 把 `encode` 出来的文件拆成 (global 号, 字段字节)。
///
/// 只解结构（头 14 字节 + 定义消息 5 字节 + 每字段 3 字节），**不做任何单位
/// 换算**——所以它不会跟着 encode 的常量一起错，能当一把独立的尺子用。
/// 这是我们唯一的「第二解码器」，别在里面加业务判断。
fn data_messages(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    let start = bytes[0] as usize;
    let data_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let data = &bytes[start..start + data_size];
    let mut defs: HashMap<u8, (u16, usize)> = HashMap::new();
    let mut i = 0usize;
    while i < data.len() {
        let hdr = data[i];
        i += 1;
        if hdr & 0x40 != 0 {
            let global = u16::from_le_bytes([data[i + 2], data[i + 3]]);
            let n = data[i + 4] as usize;
            i += 5;
            let mut len = 0usize;
            for _ in 0..n {
                len += data[i + 1] as usize;
                i += 3;
            }
            defs.insert(hdr & 0x0F, (global, len));
        } else if let Some(&(global, len)) = defs.get(&(hdr & 0x0F)) {
            out.push((global, data[i..i + len].to_vec()));
            i += len;
        } else {
            break;
        }
    }
    out
}

/// encode 里的字段顺序（record / lap / session / activity），照抄定义消息。
/// 定义改了这里就对不上，测试会红——那是提醒你同步改，不是噪声。
fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn i32_at(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[test]
fn 编码按fit协议写换算值不是自产自销() {
    // 以前 encode 只有 roundtrip：编码解码共用同一常量，把 `/100` 改成 `*100`
    // 两边一起错，测试照样绿。变异测试一扫，encode 侧二十多个换算变异全漏网。
    // 这里直接读字节、断言协议规定的整数，换算改坏必红。
    // 起点故意取「FIT 纪元 + 1 小时」：字节里就该是 3600，少减了纪元偏移
    // 会写成 1.16e9 那种 unix 秒，一眼就能看出。
    let start = Utc.timestamp_opt(FIT_EPOCH + 3600, 0).unwrap();
    let mut a = Activity::new(
        start,
        Sport::Running,
        SourceKind::Gpx,
        PathBuf::from("x.gpx"),
    );
    a.summary.duration_secs = Some(100);
    a.summary.distance_m = Some(1234.5);
    a.summary.calories = Some(321);
    a.points = vec![
        TrackPoint {
            time: Some(start),
            lat: Some(90.0),
            lon: Some(45.0),
            altitude: Some(100.0),
            distance: Some(123.45),
            heart_rate: Some(140),
            cadence: Some(168),
            speed: Some(2.8),
        },
        TrackPoint {
            time: Some(start + chrono::Duration::seconds(100)),
            ..Default::default()
        },
    ];

    let msgs = data_messages(&encode(&a, 1));
    // record：253(4) 0(4) 1(4) 3(1) 4(1) 5(4) 73(4) 78(4)
    let recs: Vec<&Vec<u8>> = msgs
        .iter()
        .filter(|(g, _)| *g == 20)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(recs.len(), 2, "两个轨迹点就该写两条 record");
    let p0 = recs[0];
    assert_eq!(u32_at(p0, 0), 3600, "时间戳是距 FIT 纪元的秒数");
    assert_eq!(i32_at(p0, 4), 1 << 30, "90° = 2^30 semicircles");
    assert_eq!(i32_at(p0, 8), 1 << 29, "45° = 2^29 semicircles");
    assert_eq!(p0[12], 140, "心率原样");
    assert_eq!(p0[13], 168, "步频原样");
    assert_eq!(u32_at(p0, 14), 12_345, "距离是厘米：123.45 m → 12345");
    assert_eq!(u32_at(p0, 18), 2_800, "速度是 mm/s：2.8 → 2800");
    assert_eq!(u32_at(p0, 22), 3_000, "高度 raw/5-500：(100+500)*5");
    // lap：253(4) 2(4) 7(4) 8(4) 9(4) 11(2) 25(1)
    let lap = msgs
        .iter()
        .find(|(g, _)| *g == 19)
        .map(|(_, b)| b)
        .expect("要有 lap");
    assert_eq!(u32_at(lap, 8), 100_000, "lap 总耗时是毫秒");
    assert_eq!(u32_at(lap, 12), 100_000, "lap 计时耗时是毫秒");
    assert_eq!(u32_at(lap, 16), 123_450, "lap 距离是厘米");
    assert_eq!(u16::from_le_bytes([lap[20], lap[21]]), 321, "卡路里");
    // session：253(4) 2(4) 5(1) 6(1) 7(4) 8(4) 9(4) 11(2) 16(1) 17(1)
    //          18(1) 26(2) 28(1) 124(4) 125(4)
    let s = msgs
        .iter()
        .find(|(g, _)| *g == 18)
        .map(|(_, b)| b)
        .expect("要有 session");
    assert_eq!(s[8], 1, "sport = running");
    assert_eq!(u32_at(s, 10), 100_000, "session 总耗时是毫秒");
    // 字段 7（total_elapsed_time）和 8（total_timer_time）是两列，
    // 佳明在「计时」和「总时间」上分别显示。变异测试发现只断言了前一个，
    // 把第二个的 `* 1000` 改成 `/ 1000` 照样绿——两条都得盯。
    assert_eq!(u32_at(s, 14), 100_000, "session 计时耗时是毫秒");
    assert_eq!(u32_at(s, 18), 123_450, "session 距离是厘米");
    assert_eq!(s[24], 140, "平均心率");
    assert_eq!(s[25], 140, "最大心率");
    assert_eq!(u32_at(s, 30), 12_345, "平均速度 mm/s = 1234.5m/100s");
    assert_eq!(u32_at(s, 34), 2_800, "最大速度取轨迹点里的峰值");
    // activity：253(4) 0(4) 1(2) 2(1) 3(1) 4(1)
    let act_msg = msgs
        .iter()
        .find(|(g, _)| *g == 34)
        .map(|(_, b)| b)
        .expect("要有 activity");
    assert_eq!(u32_at(act_msg, 4), 100_000, "activity 总耗时是毫秒");
    assert_eq!(u16::from_le_bytes([act_msg[8], act_msg[9]]), 1);
}

#[test]
fn 缺数据的字段写无效哨兵不是零() {
    // 没有 GPS 的跑步机记录、只有时间的轨迹点：lat/lon/distance/speed/altitude
    // 必须写成 FIT 的 invalid（各类型 MAX），不能写 0。
    // 写 0 的后果不是「显示空白」：高度 0 会被佳明读成 -500 m，速度 0 会被
    // 读成「站着不动」，轨迹全挤到几内亚湾。变异测试把 invalid 改成 0/1 时，
    // 原来的 roundtrip 测试一声不吭。
    let start = DateTime::parse_from_rfc3339("2026-11-01T01:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut a = Activity::new(
        start,
        Sport::TreadmillRunning,
        SourceKind::Tcx,
        PathBuf::from("x.tcx"),
    );
    a.summary.duration_secs = Some(100);
    a.points = vec![TrackPoint {
        time: Some(start),
        ..Default::default()
    }];

    let msgs = data_messages(&encode(&a, 1));
    let p = msgs
        .iter()
        .find(|(g, _)| *g == 20)
        .map(|(_, b)| b)
        .expect("要有 record");
    assert_eq!(i32_at(p, 4), i32::MAX, "没有纬度要写 sint32 invalid");
    assert_eq!(i32_at(p, 8), i32::MAX, "没有经度要写 sint32 invalid");
    assert_eq!(p[12], 0xFF, "没有心率要写 uint8 invalid");
    assert_eq!(p[13], 0xFF, "没有步频要写 uint8 invalid");
    assert_eq!(u32_at(p, 14), u32::MAX, "没有累计距离要写 uint32 invalid");
    assert_eq!(u32_at(p, 18), u32::MAX, "没有速度要写 uint32 invalid");
    assert_eq!(u32_at(p, 22), u32::MAX, "没有高度要写 uint32 invalid");

    // 同一个文件再读回来，这些字段必须是 None——不是 0.0 或者 -500。
    let back = parse_bytes(&encode(&a, 1), &PathBuf::from("t.fit"))
        .unwrap()
        .remove(0);
    let q = &back.points[0];
    assert_eq!(q.lat, None);
    assert_eq!(q.lon, None);
    assert_eq!(q.distance, None);
    assert_eq!(q.speed, None);
    assert_eq!(q.altitude, None);
    assert_eq!(q.heart_rate, None);
}

#[test]
fn 没有时长时平均速度写零不是无穷大() {
    // avg_speed = 距离 / 时长。时长 0（只有一个轨迹点）时若真去除，会得到 inf，
    // clamp 成 42 亿 mm/s——佳明会画出 4200 km/h 的峰值。`
    // `if dur > 0` 的 `>` 被改成 `>=` 就是这个后果。
    let start = DateTime::parse_from_rfc3339("2026-11-01T01:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut a = Activity::new(
        start,
        Sport::Running,
        SourceKind::Gpx,
        PathBuf::from("x.gpx"),
    );
    a.points = vec![TrackPoint {
        time: Some(start),
        distance: Some(1000.0),
        ..Default::default()
    }];
    assert_eq!(a.duration_secs(), 0, "一个点算不出时长");
    assert!((a.distance_m() - 1000.0).abs() < 1e-9);

    let msgs = data_messages(&encode(&a, 1));
    let s = msgs
        .iter()
        .find(|(g, _)| *g == 18)
        .map(|(_, b)| b)
        .expect("要有 session");
    assert_eq!(u32_at(s, 30), 0, "算不出平均速度就写 0，不能写 inf");
}

#[test]
fn 只有文件头没有数据的fit说的是没数据不是文件坏了() {
    // 「开表就断」的空文件、或者只拷到头的残片，和「你给的不是 FIT」是两回事：
    // 一个让人换文件，一个让人重新导一次。判据的边界就在
    // `len == header_size + 2`（头 + 尾部 CRC，中间 0 字节）——差一个字节，
    // 文案就把人引到错误的方向。变异测试在这里有 4 个漏网。
    let mut out = Vec::new();
    out.push(12); // 12 字节头，没有头 CRC
    out.push(0x10);
    out.extend_from_slice(&PROFILE_VERSION.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data_size = 0
    out.extend_from_slice(b".FIT");
    let fcrc = crc16(&out);
    out.extend_from_slice(&fcrc.to_le_bytes());
    assert_eq!(out.len(), 14, "样本要正好是「头 + CRC」不多不少");

    let err = parse_bytes(&out, &PathBuf::from("empty.fit"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("没有可用的运动数据"),
        "空文件要说「没数据」：{err}"
    );
    assert!(
        !err.contains("不是 FIT"),
        "头是好的，别说人家给错文件：{err}"
    );
    assert!(!err.contains("文件头"), "头也完整，别说头坏了：{err}");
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
