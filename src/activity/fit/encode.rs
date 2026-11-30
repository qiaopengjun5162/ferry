//! FIT 编码：把统一活动模型写成手表和 Connect 都认的 `.fit`。
//!
//! 字段号按官方 profile 21.x。只写我们真有数据的字段——缺心率就写 invalid
//! （各基础类型的 MAX），绝不补 0：0 会被佳明当成「心率 0」「海拔 -500 m」
//! 老老实实画进图里，比不写更坏。

use super::super::model::Activity;
use super::{PROFILE_VERSION, crc16, fit_time};

// ---------------------------------------------------------------- 编码

pub(super) struct Def {
    pub(super) local: u8,
    pub(super) global: u16,
    pub(super) fields: Vec<(u8, u8, u8)>, // (字段号, 字节数, 基础类型)
}

pub(super) fn push_def(out: &mut Vec<u8>, d: &Def) {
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

pub(super) fn push_data(out: &mut Vec<u8>, local: u8, body: &[u8]) {
    out.push(local);
    out.extend_from_slice(body);
}

pub(super) const T_U8: u8 = 0x02;
pub(super) const T_U16: u8 = 0x84;
pub(super) const T_U32: u8 = 0x86;
pub(super) const T_S32: u8 = 0x85;
pub(super) const T_ENUM: u8 = 0x00;
pub(super) const T_U32Z: u8 = 0x8C;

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
