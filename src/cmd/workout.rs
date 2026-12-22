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

/// 没给计划路径、又是真终端时不能卡在 stdin 等输入。
fn requires_plan_arg(no_plan: bool, is_terminal: bool) -> bool {
    no_plan && is_terminal
}

/// 有训练计划写进去了才报这一行；0 个时不说。
fn workout_success_line(ok: usize, name: &str) -> Option<String> {
    if ok > 0 {
        Some(format!(
            "{ok} 个训练计划已送进手表。拔线后手表会重新索引，到「训练 → 训练计划」里找「{name}」。"
        ))
    } else {
        None
    }
}

/// 一个都没写进去才算失败。
fn workout_none_written(ok: usize) -> bool {
    ok == 0
}

pub(crate) fn dispatch(
    plan_path: Option<PathBuf>,
    out: Option<PathBuf>,
    dry_run: bool,
    intervals: bool,
    device: Arc<dyn MusicDevice>,
) -> Result<()> {
    // 没给路径、又是真终端时别卡住等 stdin——先说清楚怎么给
    if requires_plan_arg(plan_path.is_none(), std::io::stdin().is_terminal()) {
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

    let temp_fit = out.is_none();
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
        if temp_fit {
            let _ = std::fs::remove_file(&fit_path);
        }
        anyhow::bail!(
            "{e}\n查一下手表：插好 USB、选「传输文件」模式，屏幕若弹「允许」先点允许。\n只想先生成 FIT 不送表：ferry workout {} --out plan.fit",
            plan_path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
    }

    let files = vec![fit_path.clone()];
    let pushed = device.push_workouts(&files, &mut |_n, _total, name| {
        println!("送进手表：{name}");
    });
    if temp_fit {
        let _ = std::fs::remove_file(&fit_path);
    }
    let report = pushed.context("写训练计划到手表失败")?;

    println!("写进 {}", report.folder);
    if let Some(line) = workout_success_line(report.ok, &plan.name) {
        println!("{line}");
    }
    for note in &report.notes {
        println!("提示：{note}");
    }
    for (name, why) in &report.failed {
        eprintln!("没成：{name} — {why}");
    }
    if workout_none_written(report.ok) {
        anyhow::bail!("训练计划没送进去，见上面的原因");
    }
    Ok(())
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
    use ferry::DeviceInfo;
    use ferry::activity::model::ActivityPushReport;
    use ferry::{RemoteSong, TargetFolder, UploadReport, VerifyReport};

    struct FakeDevice {
        serial: String,
        ok: usize,
        info_fails: bool,
    }

    impl FakeDevice {
        fn new(serial: &str, ok: usize) -> Self {
            Self {
                serial: serial.to_string(),
                ok,
                info_fails: false,
            }
        }
    }

    impl MusicDevice for FakeDevice {
        fn info(&self) -> Result<DeviceInfo> {
            if self.info_fails {
                return Err(anyhow::anyhow!("没连上手表"));
            }
            Ok(DeviceInfo {
                name: "Forerunner 265".into(),
                serial: self.serial.clone(),
                total: 0,
                free: 0,
                folders: vec![],
            })
        }

        fn upload(
            &self,
            _items: &[RemoteSong],
            _folder: TargetFolder,
            _on_progress: &mut dyn FnMut(usize, usize, &str),
        ) -> Result<UploadReport> {
            Err(anyhow::anyhow!("测试里不该传歌"))
        }

        fn remove(&self, _folder: TargetFolder, _names: &[String]) -> Result<usize> {
            Err(anyhow::anyhow!("测试里不该删文件"))
        }

        fn verify(
            &self,
            _targets: &[(String, [u8; 32])],
            _on_progress: &mut dyn FnMut(usize, usize, &str),
        ) -> Result<VerifyReport> {
            Err(anyhow::anyhow!("测试里不该巡检"))
        }

        fn push_activities(
            &self,
            _files: &[PathBuf],
            _on_progress: &mut dyn FnMut(usize, usize, &str),
        ) -> Result<ActivityPushReport> {
            Err(anyhow::anyhow!("测试里不该写活动"))
        }

        fn push_workouts(
            &self,
            files: &[PathBuf],
            _on_progress: &mut dyn FnMut(usize, usize, &str),
        ) -> Result<ActivityPushReport> {
            assert!(files.iter().all(|p| p.exists()), "推送时 FIT 应该还在");
            Ok(ActivityPushReport {
                ok: self.ok,
                folder: "GARMIN/Workouts".into(),
                ..Default::default()
            })
        }
    }

    #[test]
    fn 模板是合法计划() {
        let plan: Plan = serde_json::from_str(example_json()).expect("模板得能解析");
        ferry::workout::validate(&plan).expect("模板得能通过验证");
        assert_eq!(plan.steps.len(), 4);
    }

    #[test]
    fn 分支真值表和边界都单独钉住() {
        assert!(requires_plan_arg(true, true));
        assert!(!requires_plan_arg(true, false));
        assert!(!requires_plan_arg(false, true));
        assert!(!requires_plan_arg(false, false));

        assert_eq!(workout_success_line(0, "x"), None);
        let line = workout_success_line(2, "800m x6 间歇").unwrap();
        assert_eq!(
            line,
            "2 个训练计划已送进手表。拔线后手表会重新索引，到「训练 → 训练计划」里找「800m x6 间歇」。"
        );

        assert!(workout_none_written(0));
        assert!(!workout_none_written(1));
        assert!(!workout_none_written(2));
    }

    #[test]
    fn 序列号从手表来且假设备能跑通写入清理() {
        let good = FakeDevice::new("12345", 1);
        assert_eq!(serial_from_device(&good), 12345);
        let bad = FakeDevice::new("不是数字", 1);
        assert_eq!(serial_from_device(&bad), 0);
        let offline = FakeDevice {
            info_fails: true,
            ..FakeDevice::new("12345", 1)
        };
        assert_eq!(serial_from_device(&offline), 0);

        let dir = tempfile::tempdir().unwrap();
        let plan = dir.path().join("fake-plan.json");
        std::fs::write(&plan, example_json()).unwrap();
        let temp_fit = std::env::temp_dir().join("fake-plan.ferry-workout.fit");
        let _ = std::fs::remove_file(&temp_fit);

        let ok_dev: Arc<dyn MusicDevice> = Arc::new(FakeDevice::new("12345", 1));
        dispatch(Some(plan.clone()), None, false, false, ok_dev).unwrap();
        assert!(!temp_fit.exists(), "成功推送后临时 FIT 要清掉");

        let zero_dev: Arc<dyn MusicDevice> = Arc::new(FakeDevice::new("12345", 0));
        let err = dispatch(Some(plan), None, false, false, zero_dev).unwrap_err();
        assert!(
            err.to_string().contains("训练计划没送进去"),
            "0 个写入要算失败：{err}"
        );
        assert!(!temp_fit.exists(), "失败推送后临时 FIT 也要清掉");
    }
}
