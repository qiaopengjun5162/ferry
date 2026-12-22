//! `ferry workout …`：把结构化训练计划编成 FIT，送进佳明的 Workouts 目录。
//!
//! 两种用法：
//!   ferry workout plan.json          编译 + 送进手表（要插表）
//!   ferry workout plan.json --out x  只编译到 x.fit，不碰手表
//!
//! 第二种是给 AI / 脚本用的：不插表也能生成合法 workout，或先看清字节再送。
//! 和 `run watch` 一样，命令层只做「读文件 → 调 lib → 用人话报结果」。

use anyhow::{Context, Result};
use ferry::MusicDevice;
use ferry::device::probe;
use ferry::workout::{Plan, write_plan};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 从 stdin 读一份计划 JSON。管道里的 AI 脚本可以直接 `cat plan.json | ferry workout`。
fn read_plan_from_stdin() -> Result<Plan> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("从标准输入读计划失败")?;
    serde_json::from_str(&buf).context("计划 JSON 格式不对")
}

use std::io::Read;

/// 解析计划：给路径就读文件，没给就从 stdin 读。
fn load_plan(path: Option<&Path>) -> Result<Plan> {
    match path {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .with_context(|| format!("读不到计划文件：{}", p.display()))?;
            serde_json::from_str(&text)
                .with_context(|| format!("计划 JSON 格式不对：{}", p.display()))
        }
        None => read_plan_from_stdin(),
    }
}

/// workout 文件的序列号来源：从手表信息里取，没有就用一个固定占位。
///
/// FIT file_id 的 serial_number 不是这次写入的关键字段（佳明按文件名和
/// workout_step 内容认），但不能编一个会撞的；从真表读到的序列号最稳。
fn serial_from_device(device: &dyn MusicDevice) -> u32 {
    match probe(device) {
        Ok(info) => info.serial.parse::<u32>().unwrap_or(0),
        Err(_) => 0,
    }
}

pub(crate) fn dispatch(
    plan_path: Option<PathBuf>,
    out: Option<PathBuf>,
    dry_run: bool,
    intervals: bool,
    device: Arc<dyn MusicDevice>,
) -> Result<()> {
    // 没给路径、又是真终端时别卡住等 stdin——先说清楚怎么给
    if plan_path.is_none() && std::io::stdin().is_terminal() {
        anyhow::bail!(
            "给我一份计划 JSON，例如：ferry workout plan.json\n\
             计划长什么样：ferry workout --example"
        );
    }

    let plan = load_plan(plan_path.as_deref())?;

    if intervals {
        ferry::workout::validate(&plan).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
        let text = ferry::workout::to_intervals(&plan);
        match out.as_deref() {
            Some(p) => {
                std::fs::write(p, text).with_context(|| format!("写课表失败：{}", p.display()))?;
                println!(
                    "计划「{}」的 Intervals 课表写好了：{}",
                    plan.name,
                    p.display()
                );
            }
            None => print!("{text}"),
        }
        return Ok(());
    }

    // --example：打一份能直接改的模板（在 load 之后判断会误读 stdin，
    // 所以在 main.rs 里单独拦截；这里只做正常路径）
    let fit_path = match out.as_deref() {
        Some(p) => p.to_path_buf(),
        None => {
            let base = plan_path
                .as_deref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("workout");
            std::env::temp_dir().join(format!("{base}.ferry-workout.fit"))
        }
    };

    if dry_run {
        // 只验证 + 编译到内存，不落文件也不碰手表。
        ferry::workout::validate(&plan).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
        let bytes = ferry::workout::compile(&plan, 0)
            .ok_or_else(|| anyhow::anyhow!("计划无法编码成 FIT workout"))?;
        println!(
            "--dry-run：计划「{}」合法，编成 {} 字节的 FIT workout，没写文件也没送表。",
            plan.name,
            bytes.len()
        );
        return Ok(());
    }

    let serial = if out.is_some() {
        0 // 不送表时不需要真序列号；0 也是官方样本用过的合法值
    } else {
        serial_from_device(device.as_ref())
    };

    let size = write_plan(&plan, serial, &fit_path)?;
    println!(
        "计划「{}」编好了：{}（{} 字节）",
        plan.name,
        fit_path.display(),
        size
    );

    if out.is_some() {
        // 指定了 --out 就只落本地，不碰手表。让 AI 脚本能离线生成。
        return Ok(());
    }

    if let Err(e) = probe(device.as_ref()) {
        anyhow::bail!(
            "{e}\n查一下手表：插好 USB、选「传输文件」模式，屏幕若弹「允许」先点允许。\n只想先生成 FIT 不送表：ferry workout {} --out plan.fit",
            plan_path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
    }

    let files = vec![fit_path.clone()];
    let report = device
        .push_workouts(&files, &mut |_n, _total, name| {
            println!("送进手表：{name}");
        })
        .context("写训练计划到手表失败")?;

    println!("写进 {}", report.folder);
    if report.ok > 0 {
        println!(
            "{} 个训练计划已送进手表。拔线后手表会重新索引，到「训练 → 训练计划」里找「{}」。",
            report.ok, plan.name
        );
    }
    for note in &report.notes {
        println!("提示：{note}");
    }
    for (name, why) in &report.failed {
        eprintln!("没成：{name} — {why}");
    }
    if report.ok == 0 {
        anyhow::bail!("训练计划没送进去，见上面的原因");
    }
    Ok(())
}

/// 看一个明确给到的文件是不是训练计划 JSON。
///
/// 只用于用户直接丢过来的文件，不扫目录：解析 + 校验都过了才算，
/// 随机 JSON 不能冒充计划，也不能让用户以为认对了。
pub(crate) fn looks_like_plan(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !is_json {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(plan) = serde_json::from_str::<Plan>(&text) else {
        return false;
    };
    ferry::workout::validate(&plan).is_ok()
}

/// 给 `--example` 用的模板。单独成函数，测试能直接断言它是合法计划。
pub(crate) fn example_json() -> &'static str {
    r#"{
  "name": "800m x6 间歇",
  "sport": "running",
  "steps": [
    { "name": "热身", "type": "time", "seconds": 600 },
    { "name": "间歇 800m", "type": "distance", "meters": 800 },
    { "name": "慢跑恢复 400m", "type": "distance", "meters": 400 },
    { "name": "放松", "type": "time", "seconds": 600 }
  ]
}
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 模板是合法计划() {
        let plan: Plan = serde_json::from_str(example_json()).expect("模板得能解析");
        ferry::workout::validate(&plan).expect("模板得能通过验证");
        assert_eq!(plan.steps.len(), 4);
    }

    #[test]
    fn 只认解析且校验都过的计划json() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("plan.json");
        std::fs::write(&good, example_json()).unwrap();
        assert!(looks_like_plan(&good), "合法计划要被认出来");

        let upper = dir.path().join("PLAN.JSON");
        std::fs::write(&upper, example_json()).unwrap();
        assert!(looks_like_plan(&upper), "扩展名大小写不影响");

        let random = dir.path().join("notes.json");
        std::fs::write(&random, r#"{"hello":"world"}"#).unwrap();
        assert!(!looks_like_plan(&random), "普通 JSON 不能冒充训练计划");

        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, r#"{"name":"空计划","sport":"running","steps":[]}"#).unwrap();
        assert!(!looks_like_plan(&bad), "校验不过的计划不算");

        let wrong_ext = dir.path().join("plan.txt");
        std::fs::write(&wrong_ext, example_json()).unwrap();
        assert!(!looks_like_plan(&wrong_ext), "扩展名不对不猜");

        assert!(!looks_like_plan(&dir.path().join("missing.json")));
    }
}
