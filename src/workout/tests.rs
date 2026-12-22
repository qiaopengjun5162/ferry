//! 字节级测试：拿 Garmin 官方 SDK 生成的黄金样本当独立尺子。
//! 不靠 encode→decode roundtrip（自产自销测不出常量错）。

use super::encode::encode_plan;
use super::plan::{Duration, Plan, Sport, Step, validate};
use super::{is_plan_file, plan_file_error};
use crate::activity::fit::crc16;

/// 黄金样本里官方 SDK 写的 serial_number（file_id field 4）。
const GOLDEN_SERIAL: u32 = 0x4581_3DE6;

fn golden_plan() -> Plan {
    Plan {
        name: "Ferry 800m x6".into(),
        sport: Sport::Running,
        steps: vec![
            Step {
                name: "热身".into(),
                duration: Duration::Time { seconds: 600 },
            },
            Step {
                name: "间歇 800m".into(),
                duration: Duration::Distance { meters: 800 },
            },
            Step {
                name: "放松".into(),
                duration: Duration::Time { seconds: 600 },
            },
        ],
    }
}

fn golden_bytes() -> &'static [u8] {
    include_bytes!("../../tests/fixtures/workout/golden-800m.fit")
}

#[test]
fn 与官方sdk黄金样本逐字节一致() {
    let got = encode_plan(&golden_plan(), GOLDEN_SERIAL).expect("合法计划编码失败");
    assert_eq!(got.len(), golden_bytes().len(), "文件长度不一样");
    assert_eq!(
        got.as_slice(),
        golden_bytes(),
        "字节和 Garmin 官方 SDK 生成的不一致"
    );
}

#[test]
fn 头部的协议与profile版本按官方样本写死() {
    let got = encode_plan(&golden_plan(), GOLDEN_SERIAL).unwrap();
    assert_eq!(&got[0..2], &[0x0E, 0x20], "头长度/协议版本");
    assert_eq!(&got[2..4], &[0xE7, 0x52], "profile 版本应是 212.23");
    assert_eq!(&got[4..8], &[0xA4, 0x00, 0x00, 0x00], "数据区 164 字节");
    assert_eq!(&got[8..12], b".FIT");
}

#[test]
fn 头crc与文件crc都算得对() {
    let got = encode_plan(&golden_plan(), GOLDEN_SERIAL).unwrap();
    let header_crc = crc16(&got[..12]);
    assert_eq!(&got[12..14], &header_crc.to_le_bytes());
    let file_crc = crc16(&got[..got.len() - 2]);
    assert_eq!(&got[got.len() - 2..], &file_crc.to_le_bytes());
}

#[test]
fn 官方样本里file_id的workout类型和serial_number() {
    let got = encode_plan(&golden_plan(), GOLDEN_SERIAL).unwrap();
    // 头 14 + file_id 定义消息 18 = 32；数据消息头 1 字节后是字段
    assert_eq!(got[14], 0x40, "第一条是定义消息");
    assert_eq!(got[32], 0x00, "file_id 数据消息 local=0");
    assert_eq!(
        got[33], 5,
        "file.type 必须是 workout(5)，写成 4 就进历史记录"
    );
    assert_eq!(
        &got[38..42],
        &GOLDEN_SERIAL.to_le_bytes(),
        "serial_number 字段"
    );
}

#[test]
fn 时间按1000距离按100换算写进字节() {
    let got = encode_plan(&golden_plan(), GOLDEN_SERIAL).unwrap();
    let time_le = 600_000u32.to_le_bytes();
    let dist_le = 80_000u32.to_le_bytes();
    assert!(
        got.windows(time_le.len()).any(|w| w == time_le),
        "600 秒的 duration_value 应按 1000 倍写成 600000"
    );
    assert!(
        got.windows(dist_le.len()).any(|w| w == dist_le),
        "800 米的 duration_value 应按 100 倍写成 80000"
    );
    assert!(
        !got.windows(4).any(|w| w == 600u32.to_le_bytes()),
        "绝不能把 600 秒直接写成 600——佳明会读成 0.6 秒"
    );
    assert!(
        !got.windows(4).any(|w| w == 800u32.to_le_bytes()),
        "绝不能把 800 米直接写成 800——佳明会读成 8 米"
    );
}

#[test]
fn 无效计划不产出任何字节() {
    let mut p = golden_plan();
    p.steps.clear();
    assert!(validate(&p).is_err());
    assert_eq!(encode_plan(&p, GOLDEN_SERIAL), None);

    let mut p = golden_plan();
    p.steps[0].duration = Duration::Time { seconds: 0 };
    assert_eq!(encode_plan(&p, GOLDEN_SERIAL), None);
}

#[test]
fn 注入的serial真的进文件() {
    let a = encode_plan(&golden_plan(), 0).unwrap();
    let b = encode_plan(&golden_plan(), 1).unwrap();
    let diff: Vec<_> = a
        .iter()
        .zip(b.iter())
        .enumerate()
        .filter(|(_, (x, y))| x != y)
        .map(|(i, _)| i)
        .collect();
    // serial 从 0 改到 1：只在最低字节(38)有差异，另外两处是头 CRC 和文件 CRC。
    // 其余 3 个字节高位都是 0，不该变。
    assert_eq!(
        diff.len(),
        3,
        "除了 serial 最低字节和两处 CRC，其余不该变：{diff:?}"
    );
    assert!(diff.contains(&38), "serial 应写在 file_id field 4 的最低位");
}

#[test]
fn 只认解析且校验都过的计划json() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("plan.json");
    std::fs::write(
        &good,
        r#"{
  "name": "800m x6 间歇",
  "sport": "running",
  "steps": [
    { "name": "热身", "type": "time", "seconds": 600 },
    { "name": "间歇 800m", "type": "distance", "meters": 800 }
  ]
}"#,
    )
    .unwrap();
    assert!(is_plan_file(&good), "合法计划要被认出来");

    let upper = dir.path().join("PLAN.JSON");
    std::fs::write(&upper, std::fs::read_to_string(&good).unwrap()).unwrap();
    assert!(is_plan_file(&upper), "扩展名大小写不影响");

    let random = dir.path().join("notes.json");
    std::fs::write(&random, r#"{"hello":"world"}"#).unwrap();
    assert!(!is_plan_file(&random), "普通 JSON 不能冒充训练计划");
    assert!(
        !plan_file_error(&random).unwrap().is_empty(),
        "要给出具体原因"
    );

    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, r#"{"name":"空计划","sport":"running","steps":[]}"#).unwrap();
    assert!(!is_plan_file(&bad), "校验不过的计划不算");
    assert!(
        plan_file_error(&bad).unwrap().contains("步骤"),
        "校验不过要给原因：{:?}",
        plan_file_error(&bad)
    );

    let wrong_ext = dir.path().join("plan.txt");
    std::fs::write(&wrong_ext, std::fs::read_to_string(&good).unwrap()).unwrap();
    assert!(!is_plan_file(&wrong_ext), "扩展名不对不猜");
    assert!(
        plan_file_error(&wrong_ext).is_none(),
        "不是 JSON 候选就不报计划错"
    );

    let huge = dir.path().join("huge.json");
    let good_text = std::fs::read_to_string(&good).unwrap();
    let exact = format!("{}{}", good_text, " ".repeat(1_000_000 - good_text.len()));
    std::fs::write(&huge, &exact).unwrap();
    assert_eq!(huge.metadata().unwrap().len(), 1_000_000);
    assert!(is_plan_file(&huge), "正好 1MB 还读");
    assert!(plan_file_error(&huge).is_none());

    let over = dir.path().join("over.json");
    let over_text = format!("{}{}", good_text, " ".repeat(1_000_001 - good_text.len()));
    std::fs::write(&over, over_text).unwrap();
    assert!(!is_plan_file(&over), "多 1 字节就跳过");
    assert!(
        plan_file_error(&over).unwrap().contains("超过 1MB"),
        "太大也要说原因"
    );

    assert!(!is_plan_file(&dir.path().join("missing.json")));
    assert!(plan_file_error(&dir.path().join("missing.json")).is_none());
}
