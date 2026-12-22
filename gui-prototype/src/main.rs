//! Ferry 桌面形态原型：一个能拖文件的窗口。
//!
//! 不是第二个产品，是给现有 `ferry` 套的一层壳：
//!   - 拖拽 → 收集路径（和终端里拖进窗口是同一批路径）
//!   - 按钮 → 调用同一个 `ferry` 命令，底层能力一点没重写
//!   - 输出 → 原样显示，不替用户判断成功失败
//!
//! 单独成 crate，不进主程序依赖：主 crate 继续保持零系统依赖。

use eframe::egui;
use std::process::Command;

struct FerryApp {
    files: Vec<String>,
    status: String,
}

impl Default for FerryApp {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            status: "把歌、跑步记录、成绩单或训练计划 JSON 拖进来，然后点「送进佳明」。".to_string(),
        }
    }
}

fn ferry_bin() -> String {
    std::env::var("FERRY_BIN").unwrap_or_else(|_| "ferry".to_string())
}

fn send(files: &[String]) -> String {
    let output = Command::new(ferry_bin()).args(files).output();
    match output {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            if out.status.success() {
                if text.trim().is_empty() {
                    "送完了（命令没有输出）。".to_string()
                } else {
                    text
                }
            } else {
                format!("没送成：\n{text}")
            }
        }
        Err(e) => format!(
            "找不到 ferry 命令（{e}）。\n先装好 Ferry，或设 FERRY_BIN 指向 ferry 可执行文件。"
        ),
    }
}

impl eframe::App for FerryApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            if let Some(path) = file.path {
                self.files.push(path.to_string_lossy().into_owned());
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Ferry · 桌面摆渡原型");
            ui.label("和终端里拖文件是同一条路：给它东西，它送到该去的地方。");
            ui.separator();

            if self.files.is_empty() {
                ui.label("（还没有东西，拖进来试试）");
            } else {
                for file in &self.files {
                    ui.monospace(file);
                }
            }

            ui.horizontal(|ui| {
                if ui.button("送进佳明").clicked() {
                    if self.files.is_empty() {
                        self.status = "先拖点东西进来。".to_string();
                    } else {
                        self.status = send(&self.files);
                    }
                }
                if ui.button("清空").clicked() {
                    self.files.clear();
                    self.status = "清空了。".to_string();
                }
            });

            ui.separator();
            ui.label("命令输出：");
            ui.scroll_text_unless_empty(&self.status);
        });
    }
}

trait ScrollText {
    fn scroll_text_unless_empty(&mut self, text: &str);
}

impl ScrollText for egui::Ui {
    fn scroll_text_unless_empty(&mut self, text: &str) {
        egui::ScrollArea::vertical()
            .max_height(200.0)
            .show(self, |ui| {
                ui.monospace(text);
            });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 420.0])
            .with_title("Ferry 桌面原型")
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "Ferry 桌面原型",
        options,
        Box::new(|_cc| Ok(Box::new(FerryApp::default()))),
    )
}
