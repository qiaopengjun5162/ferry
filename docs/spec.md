# Ferry 产品规格（Spec）

状态：2026-12-22 锁定（v0.3.4 基线 + 未发布小改）。
定位与边界见 [docs/positioning.md](positioning.md)。本文件是需求、验收与任务映射的唯一来源；
后续功能**必须先改本文件，再改代码**。

## 1. 背景与目标

**背景**：佳明手表只通过 USB/MTP 暴露文件系统；佳明官方 Personal API 是 pull-only（只能读活动），
不能把外部训练计划写进手表。Gemini/ChatGPT 能生成计划但写不进手表；Garmin Coach/Keep 是封闭的
计划生成器。用户已有的外部计划（AI、教练、Intervals.icu、自己的脚本或表格）和本地数据之间，
缺一段本地执行层。

**目标**：

- **必须（MUST）** 让用户自己的训练计划可靠地写进佳明手表 `Workouts`；
- **必须（MUST）** 让跑后 GPX/TCX/FIT 在本地算成紧凑 JSON，交还用户自己的 AI；
- **应当（SHOULD）** 保留音乐、旧跑步记录、成绩单照片的本地摆渡能力；
- **不允许（MUST NOT）** 内置模型、生成计划、做教练判断、上传用户数据或伪造活动。

**一句话**：**Ferry 是佳明手表的本地摆渡：把用户自己决定要练的计划、要听的歌、要留的记录，可靠地送进佳明；把跑完的数据算回本地，交给用户自己的 AI。**

## 2. 业务范围 / 非目标

### 2.1 范围内（必须支持）

- 外部训练计划 JSON → 校验 → FIT workout → 手表（主路径）
- 跑后本地数据摘要 / 指标 → JSON（主路径）
- 本地音乐 → 佳明 Music 手表（次路径）
- 旧跑步记录 → 手表 / Connect；成绩单照片 → 本机 OCR / 手动活动（辅助路径）
- macOS 双击安装包 + `/Applications/Ferry.command` 双击入口

### 2.2 非目标（明确不允许）

- **不做** AI 计划生成、AI 教练对话、伤病预测、动作识别；
- **不做**网页、小程序、手机 App、云平台、账号系统、订阅；
- **不内置**模型、不存对话、不联网调用 AI（BYOK：用户自己的 AI 在外部）；
- **不伪造**运动记录、不托管用户数据、不替用户做训练/医疗判断；
- **不逆向** Garmin 蓝牙/Wi-Fi 私有协议；USB/MTP 是唯一可靠写入通道；
- **不追求**「AI+体育」43 个场景中的平台/场馆/硬件/视觉类业务。

## 3. 用户角色与核心场景

### 3.1 角色

| 角色 | 描述 | 是否主用户 |
|---|---|---|
| 外部计划跑者 | 计划来自外部 AI / 教练 / Intervals.icu / 自己写；想把计划落到手表并拿回真实数据 | **主用户** |
| Music 手表用户 | 只关心把本地音乐可靠传进手表 | 次用户 |
| 成绩单/旧记录用户 | 偶尔补齐成绩、导入旧数据 | 辅助 |
| 需要完整教练的新手 | 需要讲解、计划和动态调整 | **非目标**（用 Garmin Coach/Keep） |
| 只用 Garmin 自带计划的人 | 不需要额外工具 | **非目标** |

### 3.2 核心场景

1. **计划进表**：`外部 AI/教练生成 plan.json → ferry workout plan.json --dry-run → ferry plan.json → 手表「训练 → 训练计划」`。
2. **数据回来**：`跑完导出 GPX/TCX/FIT → ferry run brief / metrics → 本地 JSON → 贴回自己的 AI`。
3. **本地传歌**：`ferry 歌.mp3` 或 `ferry ~/Music` → 去重、改名、写入、读回哈希。
4. **辅助导入**：旧记录 → 手表/Connect；成绩单 → 本机 OCR → 清单/账号。

## 4. 功能需求

### F1 训练计划进手表（MUST）

- F1.1 **必须**支持 `ferry plan.json`（单文件或文件夹里的合法计划 JSON）自动识别；
- F1.2 **必须**支持 `ferry workout plan.json --dry-run` / `--out plan.fit` / `--format intervals`；
- F1.3 **必须**在写表前校验 `name/sport/steps`、step 类型与边界；非法计划不得产出任何字节；
- F1.4 **必须**区分「不是计划 JSON」与「合法计划」：随机 JSON 不得被当计划；
  明确给非法 `.json` 具体原因（格式/校验/超过 1MB）与 `ferry workout --example` 模板命令；
- F1.5 **必须**在写入后读回哈希校验；失败/没验上必须单列，不得说「都送进去了」；
- F1.6 **必须**在失败或推送结束后清理临时 `.fit`；
- F1.7 **必须**在没插手表时说明「还差一步」并给下一步命令；
- F1.8 **应当**支持一次给多个文件/混合文件夹，各自兜错、不互相拖死。

### F2 跑后数据本地输出（MUST）

- F2.1 **必须**支持 `ferry run brief <文件或目录>`，输出单次运动紧凑 JSON；
- F2.2 **必须**支持 `ferry run metrics <文件或目录> --as-of YYYY-MM-DD`，本地算 CTL / ATL / ACWR / VDOT；
- F2.3 **必须**只读本地文件、不联网、不上传；输出可 `--out` 落盘；
- F2.4 **必须**在缺字段时写 `null`/省略，不编造；`brief` 默认不导 GPS，分段有上限；
- F2.5 **必须**在空目录/无记录时给出人话提示与下一步；
- F2.6 **不允许**把输出说成训练/医疗建议。

### F3 辅助航线（SHOULD，不得回归）

- F3.1 歌 → 手表 Music：去重、读回哈希、账本永不复用文件名、无损转 MP3（可选 ffmpeg）；
- F3.2 跑步记录 → 手表历史或 Connect：按开始时间/距离判重、整理包、读回校验；
- F3.3 成绩单照片 → 本机 OCR → 清单 / 手动活动 / 官方只读核对；
- F3.4 三者共用 `ferry <东西>` 入口；裸跑进向导；`ferry run ...` 内部命令仍可用。

### F4 可靠性与连接（MUST）

- F4.1 **必须**跳过 Garmin USB 模式 `091e:0003`，等待 MTP 模式 `091e:50a1`（最多 5 秒），不得打开 `0003`；
- F4.2 **必须**按厂商号识别佳明，不能「打开第一台设备」（可能是手机）；
- F4.3 **必须**读回校验和账本；不出现「屏幕说成功、表里没有」；
- F4.4 **必须**生产代码无 `unwrap/expect/panic`（编译期 deny）；
- F4.5 **必须**默认纯 Rust MTP、零系统依赖；libmtp 退路不得腐化。

## 5. 非功能要求（必须可量化）

| 项目 | 要求 | 验证方式 |
|---|---|---|
| 测试 | 默认配置全部通过；`just verify` 同时跑 libmtp 退路和 proof-honesty | `just verify` |
| 覆盖率 | 全库行覆盖率 ≥ 89%（当前 89.6%），核心纯逻辑 ≥ 93% | `cargo llvm-cov --summary-only` |
| 变异测试 | 改动过的纯逻辑模块 0 漏网；等价变异写进 `.cargo/mutants.toml` 并注明前提 | `just FILE=... mutants` |
| 形式化 | 连接判定 Kani + Lean + 228 组对账 + proof-honesty 全绿 | `just formal-check` |
| 真机 | 至少 Forerunner 265 上传歌/活动/训练计划读回哈希一致；重启可见 | `docs/hardware-test.md` |
| 隐私 | 无服务器、无账号、无埋点；凭证/数据仅存 `~/.ferry` | 代码审查 + 文档 |
| 安装 | `.pkg` 装到 `/usr/local/bin/ferry` + `/Applications/Ferry.command`；不要求 Rust/PATH 配置 | 检查 pkg payload |

## 6. 约束与假设

- **平台**：当前只支持 macOS（arm64 打包）；其他系统未承诺。
- **设备**：完整真机验证只有 Forerunner 265；其他 MTP 表型未验证。
- **协议**：官方 Personal API 只读；Connect 写活动走非官方登录态，可能随佳明改版失效；
  失效时必须退回「生成清单、手工录入」。
- **硬件连接**：USB/MTP 是可靠写入通道；蓝牙/Wi-Fi 直传不开放，不做逆向。
- **模型**：不调用任何外部模型；用户自己的 AI 在外部分析，BYOK。
- **假设**：用户愿意按 README 插 USB、在手表确认 MTP 模式；首次打开会在 macOS 隐私设置允许一次。
- **发布**：没有 Apple 开发者证书（99 美元/年），包未签名；这是已知限制。

## 7. 接口与数据契约

### 7.1 输入：计划 JSON

```json
{
  "name": "800m x6 间歇",
  "sport": "running",
  "steps": [
    { "name": "热身", "type": "time", "seconds": 600 },
    { "name": "间歇 800m", "type": "distance", "meters": 800 }
  ]
}
```

- 必填：`name`（非空）、`sport`（当前只接受 `running`）、`steps`（至少 1 步、上限内）；
- 每步必有 `name` 和 `type`：`time` 用 `seconds`（>0），`distance` 用 `meters`（>0）；
- 单文件大小上限 1MB；超过则跳过并报原因；
- 错误类型与文案：
  - 非 `.json` / 不存在：不算计划候选（按其他格式判断）；
  - JSON 语法或字段缺失：`JSON 格式不对或缺少字段（…）；最少需要 name、sport、steps`；
  - 字段值越界/空步骤：返回 `PlanError::message()`；
  - 超过 1MB：`文件超过 1MB，不当作训练计划读取`；
  - 文件读不了：`读不了这个文件（…）`。

### 7.2 输出：`run brief` / `run metrics`

- `run brief`：每次运动一个 JSON 对象（类型、开始时间、距离、时长、配速、心率、每公里分段、来源文件名）；
  缺字段 `null`，不编造；默认不含 GPS，`--samples N` 才稀疏采样；分段最多 20 段（可调）。
- `run metrics`：CTL / ATL / ACWR / VDOT，`--as-of YYYY-MM-DD` 指定日期；
  非有限值/负值/无意义输入必须返回 `null` 或错误，不输出 NaN/负值。
- `--out` 写文件时打印 `写了 N 条摘要到 …` / `写了 N 次运动的指标到 …`；
  无记录时打印 `没读到运动记录。给 GPX / TCX / FIT 文件或文件夹。`。

### 7.3 CLI 入口与错误约定

- 主入口：`ferry <文件或文件夹>`、`ferry`（向导）、`ferry --help`、`ferry --version`；
- 训练计划：`ferry plan.json` / `ferry workout ...`；
- 内部/辅助命令：`ferry run --help` 可见 `login / key / check / cert / import / watch / connect / rm / manual / brief / metrics / playlist`；
- 错误主句必须说人话并给下一步；技术细节（MTP/FIT/OAuth）放括号；
- 「没插手表」「没登录」不算失败，算「还差一步」。

## 8. 验收标准（可验证）

| ID | 验收结果 | 验证方式 |
|---|---|---|
| A1 | `ferry plan.json` 与文件夹里的合法计划被识别并编译；普通 JSON 给出具体原因与模板命令 | `cargo test --test cli bare_ferry_recognizes_a_plan_json` / `random_json_is_not_mistaken_for_a_plan` / `workout::tests::只认解析且校验都过的计划json` |
| A2 | 无效计划不产出字节；dry-run 不落文件不碰表；out 生成 `.FIT` 魔数字节 | `workout_dry_run_keeps_no_file_and_no_watch` / `workout_out_writes_fit_with_magic_and_size` / `无效计划不产出任何字节` |
| A3 | 写入失败/成功都清理临时 `.fit`；结果如实报告 | `bare_ferry_recognizes_a_plan_json` / `cmd::workout` 假设备测试 |
| A4 | `run brief` / `metrics` 稳定 JSON、空目录提示、日期校验 | `run_brief_*` / `run_metrics_*` CLI 测试 |
| A5 | 连接状态机不打开 `0003`、不传进手机；Kani/Lean 全过 | `just formal-check` + `device::attach` 测试 |
| A6 | 生歌/记录/成绩单辅助功能不回归；`just verify` 双配置全绿 | `just verify` |
| A7 | 发布前门禁：工作区干净、版本一致、CHANGELOG、标签、form/verify 全过 | `just release-preflight` |
| A8 | 发布产物 `.pkg` 含二进制 + `Ferry.command`，版本号正确 | `pkgutil --expand-full` 检查 + 实际安装验 |

## 9. 任务拆解

| 任务 | 对应需求 | 状态 | 证据 |
|---|---|---|---|
| 训练计划 JSON 校验与 FIT 编译 | F1.2/F1.3 | 已完成 | `src/workout/`、黄金样本测试 |
| 主入口识别单文件/文件夹计划 | F1.1/F1.4 | 已完成 | `src/route.rs`、`docs/spec.md` A1 |
| 非法 JSON 原因提示与模板命令 | F1.4 | 已完成（master） | `read_plan_candidate` / `plan_file_error`、CLI 测试 |
| 写入读回校验、失败/计数如实报告 | F4.3 | 已完成 | `push_to_data_folder`、`cmd/ship.rs` |
| 临时 FIT 清理 | F1.6 | 已完成 | `cmd/workout.rs`、假设备测试 |
| 跑后 brief/metrics | F2 | 已完成 | `src/activity/brief.rs`、`src/coach/` |
| 音乐/旧记录/成绩单 | F3 | 已完成 | 现有模块 + 真机/真账号记录 |
| 连接状态机形式化 | F4.1-F4.2 | 已完成 | `formal/connection/`、`proofs/` |
| 安装包 + `Ferry.command` | 非功能-安装 | 已完成 | `scripts/build-pkg.sh`、v0.3.4 Release |
| 用户验证（5～10 人） | 定位验证 | **未开始** | 下一步：不讲解给安装包实测 |
| 蓝牙/Wi-Fi 直传 | 非目标 | 不做 | 协议不开放，见 v0.3.4 讨论 |

## 10. 风险与待确认问题

| 风险 / 问题 | 影响 | 当前处理 |
|---|---|---|
| 只在 macOS + Forerunner 265 真机验过 | 其他表型/系统可能不工作 | 文档明确；等真实反馈再扩 |
| Connect 上传是非官方登录通道 | 佳明改版可能失效 | 保留清单/手工录入退路 |
| 安装包未签名 | 首次打开被 macOS 拦截 | README 写明「隐私与安全性」允许一次；不绕 Gatekeeper |
| 用户不一定会用「插表」 | 首次成功率受影响 | 错误给下一步；安装包带双击入口；欢迎页说明 |
| 5～10 人用户验证尚未做 | 可能高估真实需求 | 下一步必须做；看重复使用而非下载量 |
| 证书 OCR 依赖图片清晰度 | 日期/成绩可能认错 | 只修结构错误，认错宁可报错，`--date` 兜底 |
| 用户想「不插线直传」 | 蓝牙/Wi-Fi 不可用 | 明确边界；不逆向协议；只支持官方导出/账号通道 |
| 生产代码 `unwrap/expect/panic` 风险 | 崩给用户 | 编译期 deny + 测试 |
| 测试数量/覆盖率数字漂移 | 文档与真实不符 | 每次改动后按 `just verify` / `llvm-cov` 对账 |

## 11. 变更记录

- 2026-12-22：v0.3.4 基线；按高质量 Spec 模板重写（10 节 + 验收/任务/风险表）；
  锁定定位、目标/非目标、两条核心用户故事、接口错误契约与交付门禁。
