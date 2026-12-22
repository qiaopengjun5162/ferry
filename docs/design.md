# Ferry 技术设计（Design）

- 对应需求：[docs/spec.md](spec.md)
- 任务台账：[docs/tasks.md](tasks.md)
- 工程纪律：[AGENTS.md](../AGENTS.md)（踩坑记录、测试与交互硬规矩以它为准）

本文件只回答「怎么做」；「做什么 / 为什么 / 验收」在 `spec.md`，本文不重复抄需求。

## 1. 总体形态

- **本地优先的单二进制 CLI**：Rust 2024，同步执行；不引入 tokio，不依赖 Web 服务。
- **默认零系统依赖**：默认只用纯 Rust MTP（`mtp-rs` + `nusb`）；`libmtp` 是可选 feature 的退路。
- **独立原型不进主程序依赖**：`gui-prototype/`（桌面拖放壳）、`zkp-prototype/`（计算完整性原型）各自成 crate。
- **无模型 / 无账号 / 无服务端**：不调用 AI、不存对话、不托管数据；联网只发生在用户主动的
  `run login / key / check / connect` 等账号操作。

## 2. 模块图（src/）

| 模块 | 职责 | 主要输入/输出 |
|---|---|---|
| `main.rs` | clap 参数、`RunOptions`、调度；顶层入口/裸跑向导 | argv → 调用 `cmd::*` |
| `cmd/ship.rs` | `ferry <东西>` 主流程：survey → 各分类发送 → 收尾报告 | 路径 → `send_things` |
| `cmd/run.rs` | `ferry run ...` 内部命令：import/watch/connect/check/list/rm/cert/login/key/brief/metrics/playlist | 子命令 → 结果 |
| `cmd/workout.rs` | 训练计划命令与写表流程：load/validate/encode/push，临时 `.fit` 清理 | plan.json → FIT / 手表 |
| `cmd/summary.rs` | 纯函数收尾文案/计数（可脱离 I/O 单测） | 计数 → 文案 |
| `route.rs` | 路径分类：歌/记录/图片/训练计划/其他；目录扫描与数量统计；`.json` 内容判计划 | 路径 → `Contents` / `Kind` |
| `device/mod.rs` | `MusicDevice` trait、设备挑选 `find_garmin`、存储挑选、读回三态、报告累加器 | 抽象设备接口 |
| `device/pure.rs` | 默认纯 Rust MTP 实现；`pollster` 桥接 async `mtp-rs` | MTP 设备 ↔ 本机文件 |
| `device/attach.rs` | 连接判定纯状态机：`091e:0003` 等 5 秒、`091e:50a1` 才打开；Kani/Lean 验证对象 | USB 设备列表 → 打开/等待/报错 |
| `device/libmtp.rs` | `--features libmtp` 退路实现；与 pure 共用判据 | libmtp ↔ 本机文件 |
| `activity/` | GPX/TCX/FIT/ZIP 解析、统一模型、判重、账本、整理包、`brief.rs` 摘要 | 运动文件 → `Activity` / JSON |
| `workout/` | 计划 IR/校验/边界、FIT 编码、Intervals 导出、计划文件判断 | JSON ↔ FIT 字节 |
| `coach/` | CTL/ATL/ACWR/VDOT 纯函数计算 | 活动 → 指标 JSON |
| `cert/` | 成绩单字段抽取、本机 OCR（swiftc 缓存）、races.json、清单渲染 | 图片 → 成绩单/清单 |
| `connect/` | Connect 登录态、OAuth/refresh、上传/核对/删除、手动活动 | 账号操作 |
| `personal.rs` | 官方 Personal API（只读）密钥缓存与活动拉取/核对 | 只读活动 |
| `scanner.rs` / `plan.rs` / `ledger.rs` / `sent.rs` / `tag.rs` / `playlist.rs` | 歌扫描去重、传输计划、文件名账本、已传指纹、ffmpeg 标签/转码、m3u8 | 媒体传输链 |
| `config.rs` / `util.rs` / `usb.rs` / `model.rs` | 配置目录发现、格式/报告工具、USB 诊断、共享数据结构 | 公共基础 |

## 3. 关键数据流

### 3.1 训练计划 → 手表（主路径）

```
argv: ferry plan.json
  → main::real_main (Cli::parse)
  → cmd::ship::send_things
  → route::survey/classify  (is_plan_file: 解析 + validate)
  → cmd::workout::dispatch
      load_plan → validate → workout::write_plan → 临时 .fit
      → device.probe() → device.push_workouts() → 读回哈希
      → 清理临时 .fit → 打印目录/结果/失败原因
```

- 校验边界在 `workout/plan.rs`（名称 ≤ 254 字节、步骤 1–255、秒/米上限）。
- 未通过校验 → 不写文件、不碰设备；主入口给出具体原因 + `ferry workout --example`。
- 写入走 `push_to_data_folder`：`upload` 后 `readback_hash` 与本地哈希比对；
  不匹配/读回不可用分别报告，不把「接口成功」当验证通过。

### 3.2 跑后数据 → 本地 JSON（主路径）

```
文件/目录 → activity 解析（GPX/TCX/FIT/ZIP）→ Activity 统一模型
  → ferry run brief   → activity::brief::Brief（单行 JSON，默认无 GPS）
  → ferry run metrics → coach::metrics::Report（CTL/ATL/ACWR/VDOT）
```

- 纯函数、确定性；不读系统时钟（由 `--as-of` 显式传入日期），不联网、不上传。
- 缺字段写 `null`；距离/时长/心率无效时不猜。
- 输出可 `--out` 写文件；错误时不留输出文件。

### 3.3 媒体/记录/成绩单（辅助）

- **歌**：`scanner` 扫描/按内容去重 → `plan` 生成计划 → `ledger` 烧新名字 →
  `tag` 视格式转码/写 genre → MTP 上传 → 读回哈希 → `ledger.confirm` + `sent` 记账。
- **跑步记录**：`activity` 解析判定/合并 → 输出 ready 包或 FIT → `run watch` / `run connect`。
- **成绩单**：`cert::ocr` 调缓存二进制 → `cert::fields` 抽字段 →
  `cert::store` 记账 → 清单/`connect::add_manual_activity`。

## 4. 设备层设计要点

- trait `MusicDevice` 抽象 `info / upload / remove / verify / push_activities / push_workouts`。
- **连接判定纯状态机**（`device/attach.rs`）：
  - 看到 Garmin VID 0x091e；
  - `091e:0003` 是 Garmin USB 模式（非 MTP）→ 等待最多 5 秒切到 `091e:50a1`；
  - 等不到明确报错，不打开 `0003`；不打开无法确认的第一台设备（避免传进手机）。
- 读回三态：`Match / Mismatch / Unreadable`；`Unreadable` 不算校验通过。
- 写活动/训练计划共用 `push_to_data_folder`，仅目标目录不同。

## 5. 状态与本地存储

| 路径（`~/.ferry/`） | 内容 |
|---|---|
| `sent.txt` | 已传文件内容指纹（SHA-256，逐行；坏行忽略并提示） |
| `ledger-<serial-hash>.jsonl` | 文件名账本 + 读回哈希（防同名幽灵条目） |
| `runs.jsonl` / `runs/ready/` / `runs/races.json` / `runs/races-checklist.md` | 运动账本、整理包、认出的比赛与清单 |
| `connect.json` | 佳明登录态（0600，原子写） |
| `personal-api-key` / 令牌缓存 | 官方只读 Personal API 凭据（0600） |
| `playlists/` / `cache/` | 播放清单、OCR 编译缓存等 |

- 写文件用临时文件 + rename 原子替换；敏感文件 0600。
- 读取失败不等于空账本：只有 `NotFound` 才当空，其余错误显式报错。

## 6. 错误处理与交互实现原则

- 生产代码 `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`。
- 错误主句说人话 + 下一步可复制命令；技术细节放括号。
- 「没插手表 / 没登录」是「还差一步」，不是失败。
- 计数与措辞抽成 `cmd/summary.rs` 纯函数便于测试；不写没有证据的「都送进去了」。
- 每次写操作都考虑临时文件清理；结果不确定的动作不自动重试。

## 7. 验证设计

| 层 | 工具/位置 | 覆盖 |
|---|---|---|
| 单元 | 各模块 `#[cfg(test)]` | 纯函数、解析、校验、渲染、MTP 假设备 |
| CLI 端到端 | `tests/cli.rs` | 跑真二进制，断言屏幕文案/退出码/文件产物 |
| 证明诚实门禁 | `tests/proof_honesty.rs` + `proofs/` | 承诺↔证据↔源码↔文档四方一致 |
| 形式化 | `formal/connection/` + `scripts/kani.sh` | 连接状态机 Lean 定理 + Kani + 228 组对账 |
| 变异测试 | `cargo mutants` + `.cargo/mutants.toml` | 纯逻辑变异漏网清零；等价变异注明前提 |
| 真机/真账号 | `docs/hardware-test.md` | Forerunner 265 读写/重启可见、6 场活动核对 |
| 发布 | `just release-preflight` / `scripts/build-pkg.sh` | 工作区干净、版本/CHANGELOG/标签、pkg 内容 |

## 8. 打包与发布

- `scripts/build-pkg.sh`：release 二进制 → `pkgbuild` → `productbuild`；
  payload 含 `/usr/local/bin/ferry` 与 `/Applications/Ferry.command`（双击入口）。
- 未签名（无 Apple 开发者证书）；postinstall 清 `com.apple.quarantine`，否则首次运行被系统杀。
- `just release-preflight` 全过后打 pkg/tar、打 tag、创建 GitHub Release；CI runner 不可用时走本地兜底。

## 9. 关键技术取舍

- **为什么纯 Rust MTP 默认**：零系统依赖（不用 libmtp/libclang/pkg-config），单二进制可分发。
- **为什么保留 libmtp 退路**：某些表型只认老后端；feature 门控 + `just verify` 双配置防腐化。
- **为什么计划 JSON 用秒/米**：让 AI/人不可能写错 FIT 原始刻度；换算与哨兵集中在编码器。
- **为什么不做蓝牙/Wi-Fi 直传**：Garmin 协议不开放；不逆向，避免固件升级失效/安全问题。
- **为什么不做内置 AI**：模型/对话/账号不归本地工具；只提供稳定 CLI + JSON 接口给外部 AI。
- **为什么写入必须读回哈希**：实测 MTP 会「接口说成功但表里没有」；不验证就是假成功。

## 10. 已知技术边界 / 后续设计空间

- 真机仅验证 Forerunner 265；其他表型需硬件验证后再扩展写策略。
- Connect 上传为非官方通道，需持续保留手工清单退路。
- 蓝牙/Wi-Fi 直传只在明确需要且有可行协议方案时才评估（当前不立项）。
- 桌面壳（`gui-prototype/`）是否产品化待用户验证后决定；不改主 crate 零系统依赖。
