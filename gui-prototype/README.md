# Ferry 桌面原型（gui-prototype）

把文件拖进窗口、调本机 `ferry` 处理并显示原始输出。**它是一个独立原型，不随主程序安装。**

## 这是什么 / 不是什么

- **是**：一个独立 crate（`eframe` / `egui` 0.31）的拖放式界面原型，给现有的 `ferry`
  命令行套一层壳——拖进去的路径原样交给 `ferry`，底层能力没有重写。
- **不是**：`ferry` 的子命令、已发布的 App、主程序的依赖，也不在 `just verify` 的范围里。

## 前置条件

- macOS + Rust 工具链（`cargo`）。Linux 上 `eframe` 可能需要额外的系统图形库，按实际报错处理。
- 本机要有一个能跑的 `ferry`（先在仓库根目录跑 `just build` 或 `just install`）。

## 启动

在仓库根目录：

```bash
cargo run --manifest-path gui-prototype/Cargo.toml
```

首次编译会拉取 GUI 依赖（eframe/egui 及其传递依赖），耗时比主程序长。

## 指定 ferry 二进制

默认会调用 `PATH` 里的 `ferry`；想指向别的构建：

```bash
FERRY_BIN=$(pwd)/target/debug/ferry cargo run --manifest-path gui-prototype/Cargo.toml
```

找不到命令时窗口会提示「找不到 ferry 命令」，并提醒先装好 Ferry 或设置 `FERRY_BIN`。

## 预期现象

- 打开一个标题为「Ferry 桌面原型」的窗口。
- 把歌、跑步记录、成绩单或训练计划 JSON 拖进窗口后，文件路径列在窗口里。
- 点「送进佳明」后，窗口下方「命令输出」区域**原样显示** `ferry` 的 stdout / stderr
  （不隐藏原始输出，方便自己判断成功还是失败；退出码非 0 时前面加「没送成：」）。
- 点「清空」会清掉已拖入的路径列表。

## 自检（可选）

```bash
cargo check --manifest-path gui-prototype/Cargo.toml
```

2026-12-20 实测：**通过**（在能联网拉取 crates 的机器上，`eframe` / `egui` 0.31.1
等依赖编译完成，约 18 秒）。若你那台机器曾用 `--offline`，本地 cargo 镜像索引里
没有 `eframe` 时会报 `no matching package named eframe found`，先联网拉一次依赖即可；
自检失败不删原型代码，也不影响主仓库的 `just verify`。

## 限制与边界

- 只做「拖文件 → 调 `ferry` → 显示输出」这一件事，不承诺功能完整度。
- 不内置 AI、不读账号密码、不替代命令行。
- 不把 `eframe` / `egui` 加进主 crate，主 crate 的依赖树里不该出现它们。

## 相关链接

- 主 [README.md](../README.md) 的「桌面原型（可选，不随主程序安装）」章节
- [AGENTS.md](../AGENTS.md)（项目纪律）
- [zkp-prototype/README.md](../zkp-prototype/README.md)（同为独立原型，边界不同）