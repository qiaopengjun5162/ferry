//! FIT 编码与解码。
//!
//! 手表只认 `.fit`（Connect 也认 GPX/TCX，但手表不认），所以想「让旧记录
//! 出现在手表的历史里」就必须自己写 FIT。
//!
//! 这里只实现活动文件必需的五种消息：file_id / event / record / lap / session
//! / activity，字段号按官方 profile（21.x），够 Garmin 正常解析。
//! 不引入第三方 FIT 库：协议本身不复杂，自己写反而能控制「缺数据就不写」，
//! 避免编造心率之类的字段。
//!
//! 拆成三块，别合并回去：
//! - `encode.rs` 把活动写成文件（往表里写时走这条）
//! - `decode.rs` 把文件读成活动（读手表导出的记录时走这条）
//! - `tests.rs` 两侧的测试，共用 `crc16`、纪元换算和协议常量
//!
//! 两侧**共用同一套换算常量**（semicircles、/100、/5-500）。这既省事又是陷阱：
//! 把 `/100` 改成 `*100`，编码解码一起错，roundtrip 一声不吭。所以两侧各有一组
//! 「按协议写死数值」的独立测试，见 `tests.rs` 里两条 `…不是自产自销`。

mod decode;
mod encode;

pub use decode::{parse_bytes, parse_path};
pub use encode::encode;
pub(crate) use encode::{Def, push_data, push_def};

use chrono::{DateTime, TimeZone, Utc};

/// FIT 纪元：1989-12-31T00:00:00Z
const FIT_EPOCH: i64 = 631_065_600;
const PROFILE_VERSION: u16 = 2100;

fn fit_time(t: DateTime<Utc>) -> u32 {
    (t.timestamp() - FIT_EPOCH).clamp(0, u32::MAX as i64) as u32
}

fn utc(secs: u32) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(FIT_EPOCH + i64::from(secs), 0).single()
}

/// FIT 的 CRC-16（多项式 0x8005 反射形式，初值 0）。
/// `pub(crate)`：workout 编译器也用同一份——CRC 写两遍就等于没测。
pub(crate) fn crc16(data: &[u8]) -> u16 {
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

#[cfg(test)]
mod tests;
