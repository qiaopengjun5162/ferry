//! 训练计划 → FIT workout → 佳明 265。
//!
//! 这是「送东西进佳明」的第四样东西：歌、跑步记录、成绩单之后，多一样
//! **训练计划**。AI（或人）写一份结构化计划（秒/米），Ferry 编成佳明
//! 认的 `.fit`，走和歌一样的 MTP 通道送进 `Workouts` 目录；跑完的活动
//! 再由已有的 `activity` 层读回来，喂回 AI——形成闭环。
//!
//! 对外只承诺佳明 265 的跑步计划（见 plan.rs 的 Sport），不追通用。
//! 编译层是纯函数、人类单位输入，Kani/Aeneas 可直接翻译成 Lean 4 证明。

mod encode;
pub mod intervals;
pub mod plan;

pub use intervals::to_intervals;
pub use plan::{Duration, Plan, PlanError, Sport, Step, validate};

use std::path::Path;

/// 计划 JSON 不该读太大的文件：目录扫描遇到大 JSON 时直接跳过，别拖慢整次扫描。
const MAX_PLAN_JSON_BYTES: u64 = 1_000_000;

/// 读一个 `.json` 候选文件并判断是否训练计划。
/// 扩展名不是 json 或文件不存在：`None`（不是候选，不算错误）。
/// 是 json 但读不了/解析不过/校验不过：`Some(Err(人话原因))`。
fn read_plan_candidate(path: &Path) -> Option<Result<Plan, String>> {
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !is_json {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() > MAX_PLAN_JSON_BYTES {
        return Some(Err("文件超过 1MB，不当作训练计划读取".into()));
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return Some(Err(format!("读不了这个文件（{e}）"))),
    };
    match serde_json::from_str::<Plan>(&text) {
        Ok(plan) => Some(match validate(&plan) {
            Ok(()) => Ok(plan),
            Err(e) => Err(e.message().to_string()),
        }),
        Err(e) => Some(Err(format!(
            "JSON 格式不对或缺少字段（{e}）；最少需要 name、steps（sport 可省略，默认 running）"
        ))),
    }
}

/// 看一个文件是不是训练计划 JSON。
///
/// 解析 + 校验都过了才算：随机 JSON 不能冒充计划，也不能让用户以为认对了。
/// 用在主入口路由（文件和文件夹都认）和 `ferry workout` 的共用判断上。
pub fn is_plan_file(path: &Path) -> bool {
    matches!(read_plan_candidate(path), Some(Ok(_)))
}

/// 明确给到 `.json` 但它不是合法训练计划时，给一句具体原因；不是候选返回 None。
pub fn plan_file_error(path: &Path) -> Option<String> {
    match read_plan_candidate(path) {
        Some(Err(why)) => Some(why),
        _ => None,
    }
}

/// 把计划编成 FIT 字节（不碰文件）。给 dry-run 和 AI 脚本用。
/// 返回 `None` 只可能是尺度换算溢出——`validate` 通过时不会发生，
/// 但编码器仍用 `checked_mul` 兜底，这里如实把失败传出去。
pub fn compile(plan: &Plan, serial: u32) -> Option<Vec<u8>> {
    if validate(plan).is_err() {
        return None;
    }
    encode::encode_plan(plan, serial)
}

/// 把计划编成 FIT 文件写到本地路径。返回写入的字节数。
///
/// 用 `std::fs::write` 之前先确认父目录存在——报「写到哪」比报「IO 错」
/// 对用户更有用。这里不建目录：调用方（CLI）决定放哪。
pub fn write_plan(plan: &Plan, serial: u32, path: &Path) -> anyhow::Result<usize> {
    validate(plan).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    let bytes = encode::encode_plan(plan, serial)
        .ok_or_else(|| anyhow::anyhow!("计划无法编码成 FIT workout"))?;
    std::fs::write(path, &bytes)
        .with_context(|| format!("写 workout 文件失败：{}", path.display()))?;
    Ok(bytes.len())
}

use anyhow::Context;

#[cfg(test)]
mod tests;
