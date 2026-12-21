//! 训练计划的输入格式与验证。
//!
//! 计划是 AI（或人）写给 Ferry 的结构化 JSON，用**人类单位**：秒、米。
//! 尺度换算（秒→×1000、米→×100）留在编码器里，不暴露给调用方——
//! AI 直接写 FIT 原始值最容易错一位，这里从接口上就挡住。
//!
//! 全部是纯函数：不碰文件、不碰环境、不碰时间。Kani/Aeneas 能直接翻译成
//! Lean 4 做机器证明。

use serde::{Deserialize, Serialize};

/// 一份训练计划。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// 计划名，会显示在手表的「训练 → 训练计划」列表里。
    pub name: String,
    /// 运动项目。暂时只支持跑步——佳明 265 的 workout 目录按项目分辨，
    /// 自行车/游泳的字段集不同，别拿跑步那套去写。
    #[serde(default)]
    pub sport: Sport,
    /// 步骤按序号执行。
    pub steps: Vec<Step>,
}

/// 只开放跑步：这一版只承诺佳明 265 的跑步计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Sport {
    #[default]
    Running,
}

impl Sport {
    /// 官方 profile 的 `sport` 枚举值：running = 1。
    pub(crate) const FIT_VALUE: u8 = 1;
}

/// 一步训练：名字 + 持续多久。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    #[serde(flatten)]
    pub duration: Duration,
}

/// 持续时间。人类单位，刻度在编码器里换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Duration {
    /// 按时间跑，单位秒。官方 duration_time 的 scale=1000。
    Time { seconds: u32 },
    /// 按距离跑，单位米。官方 duration_distance 的 scale=100。
    Distance { meters: u32 },
}

/// 验证失败的具体原因。带上第几步，用户在终端能直接改 JSON。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    EmptyName,
    NameTooLong { bytes: usize },
    NoSteps,
    TooManySteps { count: usize },
    EmptyStepName { index: usize },
    StepNameTooLong { index: usize, bytes: usize },
    ZeroDuration { index: usize },
    TimeTooLong { index: usize, seconds: u32 },
    DistanceTooLong { index: usize, meters: u32 },
}

impl PlanError {
    /// 给用户看的下一句：说清哪一步、怎么改。
    pub fn message(&self) -> String {
        match self {
            Self::EmptyName => "计划名是空的，给它起个名字（会显示在手表上）".into(),
            Self::NameTooLong { bytes } => {
                format!("计划名 {bytes} 字节太长，佳明最多放 254 字节（中文按 UTF-8 算）")
            }
            Self::NoSteps => "计划里没有步骤，至少写一步".into(),
            Self::TooManySteps { count } => {
                format!("计划有 {count} 步，超过 255 步上限")
            }
            Self::EmptyStepName { index } => {
                format!("第 {} 步没有名字，给它写一个（如「热身」）", index + 1)
            }
            Self::StepNameTooLong { index, bytes } => {
                format!("第 {} 步的名字 {bytes} 字节太长，最多 254 字节", index + 1)
            }
            Self::ZeroDuration { index } => {
                format!("第 {} 步的时长是 0，至少 1 秒 / 1 米", index + 1)
            }
            Self::TimeTooLong { index, seconds } => format!(
                "第 {} 步 {seconds} 秒太长，超过 FIT 上限（约 49 天）",
                index + 1
            ),
            Self::DistanceTooLong { index, meters } => format!(
                "第 {} 步 {meters} 米太长，超过 FIT 上限（约 42,000 km）",
                index + 1
            ),
        }
    }
}

/// FIT 定义消息里 string 字段的 size 是 u8，还要留 1 字节给结尾的 NUL。
pub(crate) const MAX_NAME_BYTES: usize = 254;
/// `num_valid_steps` 是 uint16，但本地消息定义槽只有 16 个，步骤数限 255 足够。
pub(crate) const MAX_STEPS: usize = 255;

/// 纯验证：一个计划要么合法，要么给出第一条错误。
///
/// `Duration` 的上限按编码器的乘数倒推：`seconds * 1000 <= u32::MAX`、
/// `meters * 100 <= u32::MAX`。用除法写，避免验证本身溢出。
pub fn validate(plan: &Plan) -> Result<(), PlanError> {
    let name_bytes = plan.name.len();
    if name_bytes == 0 {
        return Err(PlanError::EmptyName);
    }
    if name_bytes > MAX_NAME_BYTES {
        return Err(PlanError::NameTooLong { bytes: name_bytes });
    }
    if plan.steps.is_empty() {
        return Err(PlanError::NoSteps);
    }
    if plan.steps.len() > MAX_STEPS {
        return Err(PlanError::TooManySteps {
            count: plan.steps.len(),
        });
    }
    for (i, step) in plan.steps.iter().enumerate() {
        if step.name.is_empty() {
            return Err(PlanError::EmptyStepName { index: i });
        }
        if step.name.len() > MAX_NAME_BYTES {
            return Err(PlanError::StepNameTooLong {
                index: i,
                bytes: step.name.len(),
            });
        }
        match step.duration {
            Duration::Time { seconds } => {
                if seconds == 0 {
                    return Err(PlanError::ZeroDuration { index: i });
                }
                if seconds > u32::MAX / 1000 {
                    return Err(PlanError::TimeTooLong { index: i, seconds });
                }
            }
            Duration::Distance { meters } => {
                if meters == 0 {
                    return Err(PlanError::ZeroDuration { index: i });
                }
                if meters > u32::MAX / 100 {
                    return Err(PlanError::DistanceTooLong { index: i, meters });
                }
            }
        }
    }
    Ok(())
}

/// 把 `Duration` 换成 FIT 的 `duration_value` 原始值。
/// 只在 `validate` 通过之后调用；这里仍用 `checked_mul` 兜底，
/// 不让一个漏掉的验证把 release 构建悄悄绕回去。
pub(crate) fn duration_raw(d: Duration) -> Option<u32> {
    match d {
        Duration::Time { seconds } => seconds.checked_mul(1000),
        Duration::Distance { meters } => meters.checked_mul(100),
    }
}

/// 官方 profile 的 `duration_type` 枚举值，写进 workout_step 的第 1 字段。
pub(crate) fn duration_type(d: Duration) -> u8 {
    match d {
        Duration::Time { .. } => 0,
        Duration::Distance { .. } => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(name: &str, steps: Vec<Step>) -> Plan {
        Plan {
            name: name.into(),
            sport: Sport::Running,
            steps,
        }
    }
    fn step(name: &str, d: Duration) -> Step {
        Step {
            name: name.into(),
            duration: d,
        }
    }
    fn time(s: u32) -> Duration {
        Duration::Time { seconds: s }
    }
    fn dist(m: u32) -> Duration {
        Duration::Distance { meters: m }
    }

    #[test]
    fn 合法计划通过() {
        let p = plan(
            "Ferry 800m x6",
            vec![step("热身", time(600)), step("间歇 800m", dist(800))],
        );
        assert_eq!(validate(&p), Ok(()));
    }

    #[test]
    fn 空名字被挡() {
        assert_eq!(
            validate(&plan("", vec![step("热身", time(1))])),
            Err(PlanError::EmptyName)
        );
    }

    #[test]
    fn 空步骤被挡() {
        assert_eq!(validate(&plan("计划", vec![])), Err(PlanError::NoSteps));
    }

    #[test]
    fn 空步骤名报出第几步() {
        let p = plan("计划", vec![step("热身", time(1)), step("", time(2))]);
        assert_eq!(validate(&p), Err(PlanError::EmptyStepName { index: 1 }));
        assert!(validate(&p).unwrap_err().message().contains("第 2 步"));
    }

    #[test]
    fn 零时长两种都被挡() {
        let p = plan("计划", vec![step("热身", time(0))]);
        assert_eq!(validate(&p), Err(PlanError::ZeroDuration { index: 0 }));
        let p = plan("计划", vec![step("间歇", dist(0))]);
        assert_eq!(validate(&p), Err(PlanError::ZeroDuration { index: 0 }));
    }

    #[test]
    fn 上限用字面量不用常量() {
        // 常量被改坏时测试要跟着红，所以写死数字
        let p = plan("计划", vec![step("热身", time(u32::MAX / 1000))]);
        assert_eq!(validate(&p), Ok(()));
        let p = plan("计划", vec![step("热身", time(u32::MAX / 1000 + 1))]);
        assert!(matches!(validate(&p), Err(PlanError::TimeTooLong { .. })));
        let p = plan("计划", vec![step("间歇", dist(u32::MAX / 100))]);
        assert_eq!(validate(&p), Ok(()));
        let p = plan("计划", vec![step("间歇", dist(u32::MAX / 100 + 1))]);
        assert!(matches!(
            validate(&p),
            Err(PlanError::DistanceTooLong { .. })
        ));
    }

    #[test]
    fn 名字上限按字节不按字符() {
        let p = plan(&"中".repeat(85), vec![step("热身", time(1))]); // 255 字节
        assert!(matches!(validate(&p), Err(PlanError::NameTooLong { .. })));
        let p = plan(&"中".repeat(84), vec![step("热身", time(1))]); // 252 字节
        assert_eq!(validate(&p), Ok(()));
        // 正好 254 字节：上限是严格大于才报错，边界合法
        let p = plan(&"a".repeat(254), vec![step("热身", time(1))]);
        assert_eq!(validate(&p), Ok(()));
    }

    #[test]
    fn 步骤上限() {
        let steps: Vec<_> = (0..256).map(|i| step(&format!("s{i}"), time(1))).collect();
        assert!(matches!(
            validate(&plan("计划", steps)),
            Err(PlanError::TooManySteps { .. })
        ));
        // 正好 255 步合法：严格大于 255 才报错
        let ok: Vec<_> = (0..255).map(|i| step(&format!("s{i}"), time(1))).collect();
        assert_eq!(validate(&plan("计划", ok)), Ok(()));
    }

    #[test]
    fn 步骤名上限按字节并钉住边界() {
        // 254 字节合法
        let p = plan("计划", vec![step(&"a".repeat(254), time(1))]);
        assert_eq!(validate(&p), Ok(()));
        // 255 字节报错并指出第几步、实际字节数
        let p = plan("计划", vec![step(&"a".repeat(255), time(1))]);
        assert_eq!(
            validate(&p),
            Err(PlanError::StepNameTooLong {
                index: 0,
                bytes: 255
            })
        );
    }

    #[test]
    fn 尺度换算与类型值() {
        assert_eq!(duration_raw(time(600)), Some(600_000));
        assert_eq!(duration_raw(dist(800)), Some(80_000));
        assert_eq!(duration_type(time(1)), 0);
        assert_eq!(duration_type(dist(1)), 1);
        assert_eq!(duration_raw(time(u32::MAX)), None);
        assert_eq!(duration_raw(dist(u32::MAX)), None);
    }
}
