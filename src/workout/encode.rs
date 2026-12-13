//! 计划 → FIT workout 文件字节。
//!
//! 字段布局不靠猜：`tests/fixtures/workout/golden-800m.fit` 是 Garmin 官方
//! `garmin-fit-sdk` 的 Encoder 生成、Decoder 读回验证过的黄金样本，这里的
//! 每个定义消息和数据消息都和它逐字节对照（见 `workout/tests.rs`）。
//!
//! 只写跑步计划——文件类型 workout(5) 在官方 profile 里明确写着
//! `Directory=Workouts`，正是佳明表「训练 → 训练计划」读的目录。

use super::plan::{Plan, Sport, duration_raw, duration_type, validate};
use crate::activity::fit::{Def, crc16, push_data, push_def};

/// 官方 profile 的 `file.type = 5 (workout)`。写成 activity(4) 表当成历史记录。
const FILE_TYPE_WORKOUT: u8 = 5;
/// 官方 profile：`manufacturer: "development"` 的枚举值是 255，
/// 按 u16 小端写成 `ff 00`（黄金样本 file_id 的第 2~3 字节）。
const MANUFACTURER_DEVELOPMENT: u16 = 255;
/// 官方 profile 消息号。
const MESG_WORKOUT: u16 = 26;
const MESG_WORKOUT_STEP: u16 = 27;
const MESG_WORKOUT_SESSION: u16 = 158;

/// FIT string 的基础类型 id（官方 BASE_TYPE_STRING）。
const T_STRING: u8 = 0x07;
/// 文件头协议版本 2.0，profile 版本按官方 SDK 当前值 212.23。
const PROFILE_VERSION: u16 = 21223;

/// 把一份**已验证**的计划编成完整 FIT 文件（含 14 字节头 + 双 CRC）。
///
/// `serial` 写进 file_id 的 serial_number 字段，由调用方注入——不在这里读
/// 系统时间或随机源，测试才能断言整份文件的每一个字节。
pub(crate) fn encode_plan(plan: &Plan, serial: u32) -> Option<Vec<u8>> {
    validate(plan).ok()?;
    // 每步的 duration_raw 再兜一次：验证漏了也不能静默写 0 或溢出。
    let raw: Vec<u32> = plan
        .steps
        .iter()
        .map(|s| duration_raw(s.duration))
        .collect::<Option<Vec<_>>>()?;

    let mut body: Vec<u8> = Vec::new();

    // file_id：官方 SDK 对 workout 只写这 4 个字段，没有 time_created(3)
    push_def(
        &mut body,
        &Def {
            local: 0,
            global: 0,
            fields: vec![
                (0, 1, 0x00), // file_id.type 是 enum 基础类型（0x00）
                (1, 2, 0x84), // u16
                (2, 2, 0x84),
                (4, 4, 0x86), // u32 = serial_number（官方样本写在这里，不是 time_created）
            ],
        },
    );
    let mut b = Vec::with_capacity(9);
    b.push(FILE_TYPE_WORKOUT);
    b.extend_from_slice(&MANUFACTURER_DEVELOPMENT.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes()); // product = 0
    b.extend_from_slice(&serial.to_le_bytes());
    push_data(&mut body, 0, &b);

    // workout：message_index / sport / num_valid_steps / wkt_name
    let name_size = u8::try_from(plan.name.len() + 1).ok()?;
    push_def(
        &mut body,
        &Def {
            local: 1,
            global: MESG_WORKOUT,
            fields: vec![
                (254, 2, 0x84),           // message_index (uint16)
                (4, 1, 0x00),             // sport (enum)
                (6, 2, 0x84),             // num_valid_steps (uint16)
                (8, name_size, T_STRING), // wkt_name
            ],
        },
    );
    let mut b = Vec::with_capacity(usize::from(name_size) + 5);
    b.extend_from_slice(&0u16.to_le_bytes()); // message_index = 0
    b.push(Sport::FIT_VALUE);
    b.extend_from_slice(&(plan.steps.len() as u16).to_le_bytes());
    b.extend_from_slice(plan.name.as_bytes());
    b.push(0); // FIT string 以 NUL 结尾
    push_data(&mut body, 1, &b);

    // workout_step：每个不同的名字长度一个本地定义（官方 SDK 也这么做）
    let mut next_local = 2u8;
    let mut name_defs: std::collections::HashMap<usize, u8> = std::collections::HashMap::new();
    for (i, step) in plan.steps.iter().enumerate() {
        let size = usize::from(u8::try_from(step.name.len() + 1).ok()?);
        let local = match name_defs.get(&size) {
            Some(&l) => l,
            None => {
                let l = next_local;
                next_local = next_local.checked_add(1)?;
                push_def(
                    &mut body,
                    &Def {
                        local: l,
                        global: MESG_WORKOUT_STEP,
                        fields: vec![
                            (254, 2, 0x84),            // message_index
                            (0, size as u8, T_STRING), // wkt_step_name
                            (1, 1, 0x00),              // duration_type (enum)
                            (2, 4, 0x86),              // duration_value (uint32)
                        ],
                    },
                );
                name_defs.insert(size, l);
                l
            }
        };
        let mut b = Vec::with_capacity(size + 7);
        b.extend_from_slice(&(i as u16).to_le_bytes()); // message_index
        b.extend_from_slice(step.name.as_bytes());
        b.push(0);
        b.push(duration_type(step.duration));
        b.extend_from_slice(&raw[i].to_le_bytes());
        push_data(&mut body, local, &b);
    }

    // workout_session
    push_def(
        &mut body,
        &Def {
            local: next_local,
            global: MESG_WORKOUT_SESSION,
            fields: vec![(254, 2, 0x84)],
        },
    );
    let mut b = Vec::with_capacity(2);
    b.extend_from_slice(&0u16.to_le_bytes());
    push_data(&mut body, next_local, &b);

    // 文件头 + 两份 CRC，和活动编码器走同一套 crc16（不是复制的那份）
    let len = u32::try_from(body.len()).ok()?;
    let mut out = Vec::with_capacity(body.len() + 16);
    out.push(14);
    out.push(0x20);
    out.extend_from_slice(&PROFILE_VERSION.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(b".FIT");
    out.extend_from_slice(&crc16(&out).to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc16(&out).to_le_bytes());
    Some(out)
}
