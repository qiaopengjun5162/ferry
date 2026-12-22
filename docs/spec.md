# Ferry 产品规格（Spec）

状态：2026-12-22 锁定（v0.3.4 基线）。
定位与边界见 [docs/positioning.md](positioning.md)。后续功能先改本文件、再改代码。

## 1. 业务需求

### 1.1 一句话

**Ferry 是佳明手表的本地摆渡：把用户自己决定要练的计划、要听的歌、要留的记录，可靠地送进佳明；把跑完的数据算回本地，交给用户自己的 AI。**

不生成计划，不做 AI 教练；只做本地执行和搬运。

### 1.2 目标用户

- **主用户**：已有外部计划来源的佳明跑者（外部 AI / 教练 / Intervals.icu / 自己的脚本或表格），
  痛点是计划进不了手表、手动录入易错、跑后数据不方便交给自己的 AI。
- **次用户**：佳明 Music 手表用户，想把本地音乐可靠地送进手表。
- **辅助**：旧跑步记录、成绩单照片导入（保留现有能力，不作为主故事）。
- **非目标**：需要完整教练的新手、只用 Garmin 自带计划的人、只想聊天问建议的人。

### 1.3 为什么不直接用现成产品

- Garmin 自带计划/Garmin Coach 免费集成，但不接任意外部计划，数据也不方便给外部 AI；
- Gemini/ChatGPT 会生成计划文字，但写不进手表、碰不到本机数据；
- Keep/健身 App 是封闭内容生态；Intervals.icu 等是云平台；
- Ferry 只占「执行层/本地数据桥」这个窄缺口。

### 1.4 明确不做

- 不做 AI 计划生成、AI 教练对话、伤病预测、动作识别（「AI+体育」大多数场景不是我们）；
- 不做网页、小程序、手机 App、云平台、账号系统、订阅；
- 不内置模型、不存对话、不联网调用 AI（用户自己的 AI 在外部分析，BYOK）；
- 不伪造运动记录、不托管用户数据、不替用户做训练/医疗判断；
- 不逆向 Garmin 蓝牙/Wi-Fi 私有协议；USB/MTP 是当前可靠写入通道。

## 2. 用户故事与验收标准

### US-1：外部训练计划进手表

**作为**有外部计划来源的跑者，**我想要**把 plan.json 可靠地写进佳明手表 Workouts，
**以便**不用在 Connect 里逐项手抄。

验收：

- `ferry plan.json`、装着合法计划 JSON 的文件夹都能识别；普通 JSON 不被误判，明确给出不是计划的原因和 `ferry workout --example` 模板命令；
- 写表前校验（name/sport/steps、time/distance、步数/名称等边界）；
- 支持 `ferry workout plan.json --dry-run`、`--out plan.fit`、`--format intervals`；
- 写入后走读回哈希；结果如实报告成功/失败/没验上；不假报成功；
- 临时 FIT 在失败或推送结束后清理，不留在系统临时目录；
- 没插表时说明还差一步，并给出下一步命令；
- 真机验收：Forerunner 265 写入后拔线重启，在「训练 → 训练计划」可见（2026-12-21 已验）。

### US-2：跑后数据回本地，交给用户自己的 AI

**作为**主用户，**我想要**把 GPX / TCX / FIT 在本地算成紧凑 JSON，
**以便**贴给我自己的 AI 复盘或生成下一份计划。

验收：

- `ferry run brief <文件或目录>`：单次摘要 JSON，默认不导 GPS，分段有上限；
- `ferry run metrics <文件或目录> --as-of YYYY-MM-DD`：本地算 CTL / ATL / ACWR / VDOT；
- 两个命令只读本地文件、不联网、不上传；输出确定性、可 `--out` 落盘；
- 空目录/没有记录时给出人话提示和可照做的下一步；
- 边界写入 README：输出是原料，不构成训练/医疗建议。

### US-3：辅助航线不回归

- 歌 → 手表 Music（去重、读回哈希、账本防同名幽灵条目、无损转 MP3）；
- 跑步记录 → 手表历史或 Connect（判重、整理包、读回校验）；
- 成绩单照片 → 本机 OCR、清单、手动活动、官方只读核对；
- 三者都共用 `ferry <东西>` 入口，裸跑进向导；`run*` 内部命令仍可用。

### US-4：可靠性底线

- 不出现「屏幕说成功，表里没有」：写入必须读回校验，没验上单列；
- 连接判定跳过 Garmin USB 模式 `091e:0003`、等 `091e:50a1`；不打开错设备；
- 生产代码无 `unwrap/expect/panic`（编译期 deny）；
- 默认纯 Rust MTP、零系统依赖；libmtp 是可选退路，不能腐化。

## 3. 接口与数据契约

### 3.1 计划 JSON（输入）

最少字段：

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

- `sport` 当前只支持 `running`；
- 每步 `type` 为 `time`（`seconds`）或 `distance`（`meters`）；
- 非法计划不产出任何字节；随机 JSON 不会被当计划；
- 计划文件大小上限 1MB（扫描时跳过更大 JSON）。

### 3.2 跑后输出（输出）

- `run brief`：JSON 记录运动类型、开始时间、距离、时长、配速、心率、每公里分段、来源文件名；
  缺字段写 `null`，不编造；默认不导 GPS。
- `run metrics`：本地计算 CTL / ATL / ACWR / VDOT；日期边界明确。
- 均为外部工具可解析的稳定 JSON。

### 3.3 CLI 入口

- 顶层主入口：`ferry <文件或文件夹>`、`ferry`（向导）、`ferry --help`、`ferry --version`；
- 训练计划：`ferry plan.json` / `ferry workout ...`；
- 内部/辅助命令在 `ferry run --help`：`login / key / check / cert / import / watch / connect / rm / manual / brief / metrics / playlist`；
- 报错主句说人话、给下一步；技术原因放括号。

## 4. 验收门禁（交付前必须通过）

- `just verify`：格式检查 + clippy `-D warnings` + 默认配置测试 + libmtp 退路测试 + proof-honesty；
- `just formal-check`：Lean 独立规格 + Kani + 228 组对账 + proof-honesty；
- `just deck-check`：演示稿与 slides 一致；
- 真机/真账号按 `docs/hardware-test.md` 记录；没验上不报喜；
- `just release-preflight`：工作区干净、版本一致、CHANGELOG 有条目、标签未存在、门禁全过；
- 发布产物：`ferry-<version>-arm64.pkg`（双击安装）与 `ferry-<version>-arm64.tar.gz`。

## 5. 用户验证计划（非功能验收）

- 找 5～10 位主用户/次用户；不讲解原理，只给安装包；
- 任务：一次计划进手表；一次跑后导出 + 本地摘要 + 回给 AI；一次本地传歌；
- 记录：首次成功时间、卡点、失败原因、下一次是否主动复用；
- 关键问题：「不用 Ferry，你现在怎么解决？」
- 若多数人认为 Garmin Coach / Gemini / Keep 已满足，接受它是小众/自用工具，不硬扩成大平台。

## 6. 变更记录

- 2026-12-22：v0.3.4 基线；锁定定位、目标/非目标、两条核心用户故事与验收门禁。
