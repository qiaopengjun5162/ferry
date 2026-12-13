//! 同一份计划的第二个出口：Intervals.icu 的纯文本课表。
//!
//! FIT 给佳明手表用，文本给网页/教练脚本用。两者共用 `Plan` 这层 IR，
//! 所以 AI 写一份 JSON，就能同时得到「能送表的 FIT」和「能贴进 Intervals 的课表」，
//! 不用在两个工具里各写一遍，也不会两边不一致。
//!
//! 语法按 Intervals.icu workout builder：每一行步骤以 `- ` 开头，
//! 时长用 `10m`/`5m30s`，距离用 `0.8km`（注意 `m` 是分钟，米要写 km）。
//! 步骤名单独占一行当小节标题，这样导入后仍看得懂哪段是哪段。

use super::plan::{Duration, Plan};

fn time_text(seconds: u32) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if m > 0 {
        parts.push(format!("{m}m"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s}s"));
    }
    parts.join("")
}

fn km_text(meters: u32) -> String {
    if meters.is_multiple_of(1000) {
        return format!("{}km", meters / 1000);
    }
    let raw = format!("{}.{:03}", meters / 1000, meters % 1000);
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}km")
}

/// 把计划渲染成 Intervals.icu 能直接粘进去的课表。
///
/// 不在这里验证计划：调用方先用 `validate` 挡住非法输入，
/// 纯渲染只对已经合法的 `Plan` 负责。
pub fn to_intervals(plan: &Plan) -> String {
    let mut lines = vec![plan.name.clone()];
    for step in &plan.steps {
        lines.push(step.name.clone());
        let amount = match step.duration {
            Duration::Time { seconds } => time_text(seconds),
            Duration::Distance { meters } => km_text(meters),
        };
        lines.push(format!("- {amount}"));
    }
    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workout::{Plan, Sport, Step, validate};
    use serde_json::json;

    fn example() -> Plan {
        serde_json::from_value(json!({
            "name": "800m x6 间歇",
            "sport": "running",
            "steps": [
                { "name": "热身", "type": "time", "seconds": 600 },
                { "name": "间歇 800m", "type": "distance", "meters": 800 },
                { "name": "慢跑恢复 400m", "type": "distance", "meters": 400 },
                { "name": "放松", "type": "time", "seconds": 600 }
            ]
        }))
        .unwrap_or_else(|_| panic!("test plan"))
    }

    #[test]
    fn 时间按_intervals_写法渲染() {
        assert_eq!(time_text(600), "10m");
        assert_eq!(time_text(330), "5m30s");
        assert_eq!(time_text(30), "30s");
        assert_eq!(time_text(3720), "1h2m");
        assert_eq!(time_text(3600), "1h");
    }

    #[test]
    fn 米换成公里且不带多余零() {
        assert_eq!(km_text(800), "0.8km");
        assert_eq!(km_text(400), "0.4km");
        assert_eq!(km_text(10_000), "10km");
        assert_eq!(km_text(1_250), "1.25km");
    }

    #[test]
    fn 一份计划两种出口共用同一份_ir() {
        let plan = example();
        validate(&plan).unwrap_or_else(|_| panic!("plan valid"));
        let text = to_intervals(&plan);
        assert_eq!(
            text,
            "800m x6 间歇\n热身\n- 10m\n间歇 800m\n- 0.8km\n慢跑恢复 400m\n- 0.4km\n放松\n- 10m\n"
        );
    }

    #[test]
    fn 距离步骤不会被写成分钟() {
        let plan = example();
        let text = to_intervals(&plan);
        assert!(text.contains("- 0.8km"), "{text}");
        assert!(
            !text.contains("- 800m"),
            "intervals 里 m 是分钟，不能拿它当米"
        );
    }

    #[test]
    fn 空步骤名也照样渲染不崩溃() {
        let plan = Plan {
            name: "空名测试".into(),
            sport: Sport::Running,
            steps: vec![Step {
                name: String::new(),
                duration: Duration::Time { seconds: 60 },
            }],
        };
        let text = to_intervals(&plan);
        assert!(text.starts_with("空名测试\n\n- 1m\n"), "{text}");
    }
}
