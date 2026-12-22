# Ferry 产品规格（Spec）

- 版本：v0.3.4 基线 + 未发布小改（2026-12-22）
- 定位与边界：[docs/positioning.md](positioning.md)
- 变更原则：**必须先改本文件，再改代码**；每条功能需求可追溯到验收项与测试命令。

## 0. 使用约定（避免 Spec 过度官僚化）

- **只写「做什么 / 为什么 / 验收」**；「怎么做」（函数名、模块拆分、实现技巧）放 `AGENTS.md`、代码注释与测试，不在 Spec 里强制。
- **变更分级**：
  - L0 文案/注释/错别字：不改 Spec，直接改；跑相关测试即可；
  - L1 bug 修复：在受影响 FR 下补一条 AC / 回归测试，不新增长章节；
  - L2 新能力或行为变化：先改对应 FR + AC，再改代码；
  - L3 目标用户 / 边界 / 非目标变化：先改 `docs/positioning.md` + 本文件，并由人确认。
- **每条 FR 至少映射 1 条 AC，每条 AC 至少有一条可执行的验证命令或测试**；不写「尽量快」「性能还行」这类不可验证表述。
- **任务拆解粒度 = 可独立验收的工作块**，不为一行改动单列任务；小改动直接并入相关 T 项。
- **人机分工**：AI 不自行扩大范围或改边界；需求、定位、非目标变化必须由人确认。AI 报告完成前必须给出验证结果（命令 + 通过/失败）。

## 1. 背景与目标

**背景**：佳明手表只通过 USB/MTP 暴露文件系统；Garmin Personal API 是 **pull-only（只读活动）**，
不能把外部训练计划写进手表。Gemini/ChatGPT 能生成计划文字但写不进手表；Garmin Coach/Keep 是
封闭的计划生成器。用户已有的外部计划（AI、教练、Intervals.icu、自己的脚本/表格）与本地数据之间，
缺一段本地执行层。

**一句话**：

> **Ferry 是佳明手表的本地摆渡：把用户自己决定要练的计划、要听的歌、要留的记录，可靠地送进佳明；把跑完的数据算回本地，交给用户自己的 AI。**

**必须达成（MUST）**：

- 让用户自己的训练计划可靠写进佳明手表 `Workouts`；
- 让跑后 GPX / TCX / FIT 在本地算成紧凑、确定的 JSON，交还用户自己的 AI；
- 不出现假成功：写入后必须读回校验；
- 数据默认留在本机，不经过佳明云、不内置模型、不托管对话。

## 2. 业务范围 / 非目标

### 2.1 范围内

- 外部训练计划 JSON → 校验 → FIT workout → 手表（主路径）
- 跑后数据摘要 / 指标 → 本地 JSON（主路径）
- 本地音乐 → 佳明 Music 手表（次路径）
- 旧跑步记录 → 手表 / Connect；成绩单照片 → 本机 OCR / 手动活动（辅助路径）
- macOS `.pkg` 安装 + `Ferry.command` 双击入口

### 2.2 非目标（MUST NOT）

- 不允许做 AI 计划生成、AI 教练对话、伤病预测、动作识别；
- 不允许做网页、小程序、手机 App、云平台、账号系统、订阅；
- 不允许内置模型、存对话、联网调用 AI（BYOK：用户 AI 在外部）；
- 不允许伪造运动记录、托管用户数据、替用户做训练/医疗判断；
- 不允许逆向 Garmin 蓝牙/Wi-Fi 私有协议；USB/MTP 是唯一可靠写入通道。

### 2.3 为什么不直接替代品

| 替代品 | 它擅长 | 它缺的 |
|---|---|---|
| Garmin Coach / 自带计划 | 免费、集成、动态调整 | 接不了任意外部计划；数据不便交给外部 AI |
| Gemini / ChatGPT | 生成计划文字快 | 写不进手表、碰不到本机数据 |
| Keep / 健身 App | 课程、动作指导 | 封闭生态；不处理外部计划/设备文件 |
| Intervals.icu / TrainingPeaks | 专业课表与分析 | 云平台；本地处理/隐私诉求不同 |

## 3. 用户角色与核心场景

| 角色 | 描述 | 是否主用户 |
|---|---|---|
| 外部计划跑者 | 计划来自外部 AI / 教练 / Intervals.icu / 自己写；要落到手表并拿回真实数据 | **主用户** |
| Music 手表用户 | 只关心把本地音乐可靠传进手表 | 次用户 |
| 成绩单/旧记录用户 | 偶尔补齐成绩、导入旧数据 | 辅助 |
| 需要完整教练的新手 | 需要讲解、计划与动态调整 | **非目标**（用 Garmin Coach / Keep） |
| 只用 Garmin 自带计划的人 | 不需要额外工具 | **非目标** |

核心场景：

1. `外部 AI / 教练生成 plan.json → ferry workout plan.json --dry-run → ferry plan.json → 手表「训练 → 训练计划」`
2. `跑完导出 GPX / TCX / FIT → ferry run brief / metrics → 本地 JSON → 贴回自己的 AI`
3. `ferry 歌.mp3 或 ferry ~/Music → 去重、改名、写入、读回哈希`

## 4. 功能需求（FR）

### FR-01 训练计划自动识别（MUST）

- `ferry plan.json`：单个合法 `.json` 或装着合法计划的文件夹，**必须**被识别成训练计划并写进手表；
- **必须**只接受「解析成功 + `validate` 通过」的计划；随机 JSON 不得被误判；
- **必须**在非法 `.json` 时给出具体原因与模板命令 `ferry workout --example`；
- `ferry workout plan.json --dry-run` / `--out plan.fit` / `--format intervals` **必须**可用。

### FR-02 计划校验边界（MUST）

- `name` 非空且 ≤ 254 字节；`steps` 数量 1–255；
- 每步 `name` 非空且 ≤ 254 字节；`type=time` 时 `seconds` ∈ [1, 4_294_967]；
  `type=distance` 时 `meters` ∈ [1, 42_949_672]；
- 非法计划**不允许**产出任何 FIT 字节；校验失败**必须**指出第几步/怎么改；
- 计划文件 > 1 MB 不读；仅 `.json` 候选才走计划判断。

### FR-03 写入与回执（MUST）

- 写入手表 `GARMIN/Workouts`（及活动/音乐对应目录）后**必须**读回哈希；
- 回执**必须**分别报告：成功 / 失败（带原因）/ 读回不可用（不谎报校验通过）；
- 临时 `.fit` **必须**在探测失败或推送结束后删除；`--out` 指定的文件保留；
- 没插手表 / 未登录**必须**按「还差一步」提示，并给下一条能复制的命令。

### FR-04 跑后数据（MUST）

- `ferry run brief <文件或目录>`：每次运动一行 JSON；缺字段写 `null`；默认不导 GPS；
  每公里分段最多 20 段（`--max-splits` 可调）；
- `ferry run metrics <文件或目录> --as-of YYYY-MM-DD`：本地算 CTL / ATL / ACWR / VDOT；
  非有限/负值/无意义输入返回 `null` 或明确错误；
- 两个命令**不允许**联网/上传；`--out` 写文件时打印条数与路径；
- 空目录/无记录**必须**说清并告诉用户给 GPX / TCX / FIT。

### FR-05 辅助航线不回归（SHOULD）

- 歌 → Music 目录：去重、读回哈希、账本永不复用文件名；无损转 MP3（可选 ffmpeg）；
- 跑步记录 → 手表历史 / Connect：判重、整理包、读回校验；
- 成绩单照片 → 本机 OCR → 清单 / 手动活动 / 官方只读核对；
- 共用 `ferry <东西>` 入口；裸跑进向导；`ferry run --help` 列出内部命令。

### FR-06 设备连接与可靠性（MUST）

- 跳过 Garmin USB 模式 `091e:0003`，等待 MTP `091e:50a1`（最多 5 秒），**不允许**打开 `0003`；
- 按厂商号 0x091e 认佳明，**不允许**「打开第一台设备」（可能是手机）；
- 生产代码 **不允许** `unwrap/expect/panic`（编译期 deny）；
- 默认纯 Rust MTP、零系统依赖；libmtp 退路**必须**保持可编译、可测试。

## 5. 非功能要求（可度量）

| ID | 要求 | 验证方式 |
|---|---|---|
| NFR-01 | 默认配置测试全部通过；`just verify` 双配置（默认 + libmtp）+ proof-honesty 全绿 | `just verify` |
| NFR-02 | 默认配置测试数 ≥ 677；行覆盖率 ≥ 89%，函数覆盖率 ≥ 90% | `just verify` + `cargo llvm-cov --summary-only` |
| NFR-03 | 改动过的纯逻辑模块变异测试 0 漏网；等价变异在 `.cargo/mutants.toml` 注明前提 | `just FILE=... mutants` |
| NFR-04 | 连接判定形式化：Kani PASS + Lean 定理 + 228 组对账 + proof-honesty | `just formal-check` |
| NFR-05 | 无服务器/账号/埋点；凭证与数据只落 `~/.ferry`，权限 0600；运行时默认不联网 | 代码审查 + 测试 |
| NFR-06 | 安装包 pkg 含 `/usr/local/bin/ferry` 与 `/Applications/Ferry.command`，均 755 可执行 | `pkgutil --expand-full` 检查 |
| NFR-07 | 连接超时：单次 USB 传输 8 秒；Garmin 模式等待 5 秒；只对瞬时 Disconnected 重试 1 次 | 源码常量 + `device/attach` 测试 |

## 6. 约束与假设

- **平台**：只支持 macOS（当前打 arm64 pkg）；其他系统未承诺。
- **设备**：完整真机验证只有 Forerunner 265；其他表型未验证。
- **协议**：Personal API 只读；Connect 写活动走非官方登录态，可能随佳明改版失效；
  失效时**必须**退回「生成清单、手工录入」。
- **连接**：USB/MTP 是可靠写入通道；蓝牙/Wi-Fi 直传不开放，不逆向。
- **模型**：不调用任何外部模型；用户 AI 在外部（BYOK）。
- **签名**：没有 Apple 开发者证书（99 美元/年），pkg 未签名；首次打开需在隐私设置允许一次。
- **假设**：用户愿意按 README 插 USB 并在手表确认 MTP 模式；外部 AI 能按要求产出计划 JSON。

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

- 必填：`name`（1–254 字节）、`steps`（1–255 步）；`sport` 可省略，默认/唯一值 `running`；
- `type=time`：`seconds` ∈ [1, 4_294_967]；`type=distance`：`meters` ∈ [1, 42_949_672]；
- 单文件上限 1 MB；不是 `.json` 或不存在则不是计划候选；
- **异常响应（主入口 `ferry plan.json`）**：
  - JSON 语法错/缺字段：`这个 JSON 不是训练计划（JSON 格式不对或缺少字段（…）；最少需要 name、steps（sport 可省略，默认 running））。` + `先看一份能直接改的模板：ferry workout --example`；
  - 字段越界/空步骤：`这个 JSON 不是训练计划（计划里没有步骤，至少写一步）。` 等具体 `PlanError::message()`；
  - >1MB：`这个 JSON 不是训练计划（文件超过 1MB，不当作训练计划读取）。`；
  - 未插手表：打印编译结果后报「没连上手表…」并给 `--out` 替代命令（退出码 1）。

### 7.2 输出：`ferry workout ...`

- `--dry-run`：`--dry-run：计划「800m x6 间歇」合法，编成 225 字节的 FIT workout，没写文件也没送表。`（不落盘、不碰表）；
- `--out`：`计划「800m x6 间歇」编好了：<path>（225 字节）`，文件前 14 字节 FIT header，第 8–12 字节 `.FIT`；
- 写入手表：`写进 GARMIN/Workouts`，成功后 `1 个训练计划已送进手表。拔线后手表会重新索引，到「训练 → 训练计划」里找「<name>」。`；
- 0 个写入成功：`训练计划没送进去，见上面的原因`（退出码 1）。

### 7.3 输出：`run brief` / `run metrics`

`run brief` 单行 JSON 示例（缺心率写 null，默认没有 `samples` 键）：

```json
{"sport":"跑步","start":"2026-09-01T07:00:00Z","distance_km":0.29,"duration_secs":601,"pace_secs_per_km":2082,"avg_hr":null,"max_hr":null,"splits":[],"source":"run.gpx"}
```

`run metrics` 单行 JSON 示例（`--as-of 2026-09-01`）：

```json
{"as_of":"2026-09-01","activities":1,"vdot":null,"vdot_date":null,"ctl":0.24,"atl":1.33,"acwr":5.66,"note":"CTL/ATL 按 42/7 天指数加权；…"}
```

- `--out` 成功：`写了 N 条摘要到 <path>` / `写了 N 次运动的指标到 <path>`；文件以换行结尾；
- 日期格式错：退出码 1，提示 `日期写成 YYYY-MM-DD` 并带示例，**不留下输出文件**；
- 空目录：`没读到运动记录。给 GPX / TCX / FIT 文件或文件夹。`（退出码 1）。

### 7.4 CLI 入口

- 主入口：`ferry <文件或文件夹>`、`ferry`（向导）、`ferry --help`、`ferry --version`；
- 训练计划：`ferry plan.json` / `ferry workout ...`；
- `ferry run --help`：`login / key / check / cert / import / watch / connect / rm / manual / brief / metrics / playlist`；
- 错误主句说人话、给下一步；技术细节（MTP/FIT/OAuth）放括号。

## 8. 验收标准（每条对应 FR，可验证）

| ID | 场景与预期结果 | 对应 FR | 验证 |
|---|---|---|---|
| AC-01 | 给合法 `plan.json`（或装它的文件夹）→ 编译出 225 字节 FIT；普通 JSON → 报具体原因 + 模板命令 | FR-01/FR-02 | `bare_ferry_recognizes_a_plan_json` / `random_json_is_not_mistaken_for_a_plan` / `只认解析且校验都过的计划json` |
| AC-02 | 缺字段/空步骤/名称超 254 字节/步骤 >255/零时长 → 不产出任何字节并给可执行修正提示 | FR-02 | `workout/plan.rs` 测试 + `无效计划不产出任何字节` |
| AC-03 | `--dry-run` 后无文件无手表操作，输出固定文案 | FR-01 | `workout_dry_run_keeps_no_file_and_no_watch` |
| AC-04 | `--out` 生成文件；前 14 字节 header、8–12 `.FIT`；大小与屏幕一致 | FR-01 | `workout_out_writes_fit_with_magic_and_size` |
| AC-05 | 写表失败/成功都不留临时 `.fit`；假设备 `ok=0` 判失败、`ok=1` 判成功 | FR-03 | `cmd::workout` 假设备测试 + `bare_ferry_recognizes_a_plan_json` |
| AC-06 | 真机 Forerunner 265 写入后拔线重启在「训练 → 训练计划」可见，读回哈希一致 | FR-03 | `docs/hardware-test.md` |
| AC-07 | `run brief` 单行 JSON、缺心率 null、默认无 samples；`--out` 写文件并报条数 | FR-04 | `run_brief_*` CLI 测试 |
| AC-08 | `run metrics` 单行 JSON；错误日期失败且不留输出；空目录说人话 | FR-04 | `run_metrics_*` CLI 测试 |
| AC-09 | 歌/跑步记录/成绩单入口与回执不回归 | FR-05 | `tests/cli.rs` + 真机记录 |
| AC-10 | 连接状态机不打开 `0003`、不传进手机；Kani/Lean/对账全过 | FR-06 | `just formal-check` |
| AC-11 | `just verify` 全绿；覆盖率/变异门槛满足 | NFR-01–03 | `just verify` / `llvm-cov` / `mutants` |
| AC-12 | pkg 两文件可执行且版本正确；Release 提供 pkg+tar | NFR-06 | `pkgutil --expand-full` + `gh release view v0.3.4` |

## 9. 任务拆解（对应验收）

| 任务 | 对应 FR/AC | 状态 | 证据 |
|---|---|---|---|
| T-01 训练计划校验与 FIT 编译 | FR-02 / AC-02 | 完成 | `src/workout/plan.rs`、`encode.rs`、黄金样本 |
| T-02 主入口识别单文件/文件夹计划 | FR-01 / AC-01 | 完成 | `src/route.rs` + CLI 测试 |
| T-03 非法 JSON 原因与模板命令 | FR-01 / AC-01 | 完成（master，未发版） | `read_plan_candidate` / `plan_file_error` |
| T-04 回执、读回校验、临时 FIT 清理 | FR-03 / AC-05 | 完成 | `src/cmd/workout.rs`、假设备测试 |
| T-05 跑后 brief / metrics | FR-04 / AC-07/08 | 完成 | `src/activity/brief.rs`、`src/coach/` |
| T-06 音乐/旧记录/成绩单 | FR-05 / AC-09 | 完成 | 现有模块 + 真机/真账号 |
| T-07 连接状态机形式化 | FR-06 / AC-10 | 完成 | `formal/connection/`、`proofs/` |
| T-08 pkg 双击入口与发布 0.3.4 | NFR-06 / AC-12 | 完成 | `scripts/build-pkg.sh`、Release v0.3.4 |
| T-09 用户验证（5–10 人） | 定位验证 | **未开始** | 下一步：不讲解给安装包实测 |
| T-10 蓝牙/Wi-Fi 直传 | 非目标 | 不做 | 协议不开放，已讨论 |

## 10. 风险与待确认问题

| 风险 / 待确认 | 影响 | 缓解 / 下一步 |
|---|---|---|
| 仅在 macOS + Forerunner 265 真机验过 | 其他表型/系统可能不工作 | README/SPEC 明确；等真实用户反馈再扩 |
| Connect 上传走非官方通道 | 佳明改版可能失效 | 保留「生成清单、手工录入」退路 |
| 安装包未签名 | 首次打开被 macOS 拦 | 文档明确「隐私与安全性」允许一次；不绕 Gatekeeper |
| 用户不一定愿意插 USB | 首次成功率受影响 | 欢迎页/报错给步骤；安装包带双击入口 |
| 5–10 人用户验证未做 | 可能高估需求 | 必须做；看重复使用，不看下载量 |
| 证书 OCR 依赖图片清晰度 | 日期/成绩可能认错 | 只修结构错误；认错宁可报错，`--date` 兜底 |
| 蓝牙/Wi-Fi 直传不可用 | 用户想要不插线 | 不逆向协议；只支持官方导出/账号通道 |
| 打印版本/覆盖率漂移 | 文档与事实不符 | 每次改动按 `just verify` / `llvm-cov` 对账 |
| 待确认：外部 AI 计划 JSON 是否要固定为 v1 契约 | 影响未来兼容 | 当前以 `name/steps` 最小格式为 v1；用户确认后加 schema 版本 |
| 待确认：下一次发版是否只带未发布的非法 JSON 提示 | 版本节奏 | 已发布 0.3.4；未发布改动留待 0.3.5 |

## 11. 变更记录

- 2026-12-22：按「高质量 Spec」模板重写：FR 编号、接口成功/异常/边界示例、
  AC 编号映射、任务拆解与风险/待确认表；v0.3.4 基线 + 未发布非法 JSON 提示。
- 2026-12-22：补第 0 节「使用约定」：变更分级（L0–L3）、功能规格与技术设计分离、避免过度拆分，控制 Spec 评审负担。
