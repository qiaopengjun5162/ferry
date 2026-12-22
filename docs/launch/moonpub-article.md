---
title: "Ferry：把东西送进佳明，把数据算回本地"
digest: "一个 macOS 本地小工具：把你自己的训练计划写进佳明手表，把跑后数据算回本地，不经过佳明云，也不内置 AI。"
author: "寻月隐君"
date: 2026-12-22
tags: [佳明, Garmin, 跑步, AI, macOS, 开源]
theme: geek
cover_style: geek-black
cover: ferry-garmin-local-bridge.cover.png
---

:::intro
佳明手表只通过 USB/MTP 暴露文件系统，官方 Personal API 是 pull-only（只读活动），写不进外部训练计划；Gemini/ChatGPT 能生成计划文字，却碰不到你的手表。

我做了一个 macOS 本地小工具 **Ferry · 渡**：外部 AI 或教练排好的计划，写进佳明手表；跑完导出的 GPX / TCX / FIT，在本地算成 JSON 交回你自己的 AI。
:::

:::callout
label: 一句话
**把东西送进佳明，把数据算回本地。**

不内置模型、不做 AI 教练、不经过佳明云，也不托管你的账号和文件。
:::

## 它解决的是哪一段

Garmin Coach、Keep、Gemini 都在解决「今天该练什么」。Ferry 不抢这件事，它只处理决定做好之后的那一公里：

- **计划写不进手表**：AI / 教练 / Intervals.icu 已经排好课表，却只能在 Connect 里逐项手抄；
- **歌传不进 Music 表**：Garmin Express 卡死、要切模式，传进去还可能被手表静默丢弃；
- **跑后数据不好交给 AI**：原始轨迹太大，格式不一，直接丢给模型既超上下文，也泄露位置。

![三个卡住的地方](ferry-garmin-local-bridge.problem.png)

## 能做什么

![Ferry 能做什么](ferry-garmin-local-bridge.features.png)

### 1. 训练计划 JSON → 手表

```bash
ferry workout --example > plan.json   # 拿一份可改的模板
ferry workout plan.json --dry-run     # 只校验，不碰手表
ferry plan.json                       # 写进手表「训练 → 训练计划」
```

- 直接给 `ferry plan.json`（或一个装着计划 JSON 的文件夹）就会自动识别；
- 只接受解析 + 校验都通过的计划；随机 JSON 不会被误判；
- 非法 JSON 会说明具体原因（格式不对 / 校验不过 / 超过 1MB），并给出模板命令；
- 写入后读回哈希校验，失败如实报告；
- 已在 Forerunner 265 上写入，拔线重启后在手表「训练 → 训练计划」看到计划名。

### 2. 跑后数据 → 本地 JSON

```bash
ferry run brief run.gpx                        # 单次运动单行 JSON 摘要
ferry run metrics runs/ --as-of 2026-12-20     # CTL / ATL / ACWR / VDOT
```

- `brief` 默认不导 GPS，分段最多 20 段；缺心率写 `null`，不编造；
- `metrics` 用本地 Rust 算训练负荷和跑力指标；
- 两个命令只读本地文件，不联网、不上传。

### 3. 音乐、旧记录、成绩单

- `ferry 歌.mp3` / `ferry ~/下载`：去重、账本分配一次性文件名、读回哈希，绕开佳明「同名文件静默丢弃」的幽灵条目；
- 跑步记录 GPX / TCX / FIT：按开始时间与距离判重，整理成可拖进 Connect 的 TCX 包，或转 FIT 写进手表历史；
- `ferry 完赛证书.jpg`：本机 OCR 认日期 / 项目 / 距离 / 成绩，图片不上传；认不出宁可报错，并给 `--date` 补法；可用 `ferry run check` 走官方只读接口核对。

## 用自己的 AI，形成训练闭环

![用自己的 AI 形成闭环](ferry-garmin-local-bridge.ai-loop.png)

Ferry 不内置模型、不存对话、不联网调用 AI；它提供的是本机可调用的「手和脚」：

:::steps
1. 让外部 AI / 教练按格式产出 `plan.json`（`ferry workout --example` 是模板）
2. `ferry workout plan.json --dry-run` 本地校验
3. `ferry plan.json` 写进手表
4. 跑完导出 GPX / TCX / FIT，运行 `ferry run brief run.gpx --out brief.json`、`ferry run metrics runs/ --out metrics.json`
5. 把 `brief.json` / `metrics.json` 贴回你的 AI 会话，让它复盘或生成下一份计划
:::

边界：外部 AI 只拿到你主动给的摘要或指标；`brief` 默认不含 GPS，原始文件不用上传。这条链路适合训练负荷复盘，不是伤病预测器——没有睡眠、HRV、主观疲劳、伤病史时，任何模型也不该假装能预测伤病。

## 三步上手

![Ferry 三步上手](ferry-garmin-local-bridge.install.png)

1. 到 [GitHub Releases](https://github.com/qiaopengjun5162/ferry/releases) 下载 `ferry-0.3.5-arm64.pkg`，双击 → 输一次开机密码；
2. 「应用程序」里双击 `Ferry.command`（或终端敲 `ferry`）；
3. 把文件拖进窗口，回车。

> 第一次打开会被 macOS 拦一下：安装包未签名（没有 99 美元/年的 Apple 开发者证书），去「系统设置 → 隐私与安全性」点一次「仍要打开」。
>
> 传歌 / 写训练计划需要 USB：关闭 Garmin Express 等占用程序，插线后在手表点「允许」或选「文件传输」。

## 为什么不直接用现成产品

| 你已有的选择 | 它擅长 | 它缺的 |
|---|---|---|
| Garmin Coach / 自带计划 | 免费、同步、动态调整 | 接不了任意外部计划；数据不便给外部 AI |
| Gemini / ChatGPT | 生成计划文字快 | 写不进手表、碰不到本机数据 |
| Keep / 健身 App | 课程、动作指导 | 封闭生态；不处理外部计划和设备文件 |
| Intervals.icu / TrainingPeaks | 专业课表与分析 | 云平台；本地处理与隐私诉求不同 |

Ferry 只占一个窄缺口：**外部计划可靠进手表、跑后数据安全回本地。**

## 边界和实话

:::key-points
- 目前只在 macOS + Forerunner 265 上完整验证过；其他表型、其他系统未验证
- 传歌、写训练计划、写活动到手表必须走 USB / MTP；蓝牙/Wi-Fi 直传不开放，也不逆向协议
- 写 Garmin Connect 活动走非官方登录通道，佳明改版可能失效；失效时退回「生成清单、手工录入」
- 不伪造运动记录、不上云、不建账号、不做订阅、不内置 AI
- 安装包未签名，首次打开需手动允许一次
- 跑后指标是给外部 AI 或自己看的原料，不构成训练或医疗建议
:::

![边界和实话](ferry-garmin-local-bridge.boundaries.png)

## 项目状态

- 版本：`v0.3.5`（2026-12-22）
- 测试：默认配置 677 条测试全过，行覆盖率 89.6% / 函数 90.7%
- `just verify`：默认 + libmtp 退路 + proof-honesty 全绿
- 连接判定：Kani + Lean + 228 组对账
- 源码与 Release：<https://github.com/qiaopengjun5162/ferry>

![计划可以交给 AI，脚步得留给自己](ferry-garmin-local-bridge.coda.png)

:::closing-card
label: 把东西送进佳明，把数据算回本地
如果你也卡在「计划写不进手表 / 本地歌传不进去 / 跑完数据不知道给谁」，欢迎试用并告诉我你卡在哪一步。项目是 MIT 开源，仓库在 github.com/qiaopengjun5162/ferry。
:::
