# 小红书发布文案

## 配图（按顺序，共 9 张 GIF，静态 PNG 同目录）

1. `cards/card-01.gif` — 封面：把东西送进佳明，把数据算回本地
2. `cards/card-02.gif` — 三个痛点
3. `cards/card-03.gif` — Ferry 是什么 / 不是什么
4. `cards/card-04.gif` — 能送进去，也能算出来
5. `cards/card-05.gif` — AI 计划进手表、跑后数据喂回去
6. `cards/card-06.gif` — 三步上手
7. `cards/card-07.gif` — 常用命令
8. `cards/card-08.gif` — 边界和实话
9. `cards/card-09.gif` — 封底金句 + GitHub

> 小红书优先传 `.gif`（每张 24 帧循环、1080×1440，43–155KB）；如果平台只收静态图，用同目录同名 `.png`。

## 标题（选一个）

1. 佳明传歌 + 写训练计划，我做了个本地小工具
2. 不经过佳明云：把 AI 计划送进手表，把跑后数据算回本地
3. 适用于有自备计划的佳明跑者｜Ferry 渡

## 正文

我做了一个 macOS 本地小工具：**Ferry · 渡**。

一句话：**把东西送进佳明，把数据算回本地。**

不是 AI 教练，也不生成训练计划——你的计划来自自己的 AI、教练、Intervals.icu 或表格，我只负责把它可靠地送进佳明手表；跑完的数据再在本地算成 JSON，交回你自己的 AI。

**它能做什么：**

- 歌 → 佳明 Music 目录（去重 + 读回哈希校验）
- 跑步记录 GPX / TCX / FIT → 手表历史或 Connect
- 完赛证书照片 → 本机 OCR → 写入佳明账号
- 训练计划 `plan.json` → 手表「训练 → 训练计划」
- 跑后数据 → `ferry run brief` / `ferry run metrics` 本地算摘要与指标（CTL / ATL / ACWR / VDOT）

**为什么不用现成方案：**

- Garmin Coach / 自带计划很好，但接不了任意外部计划，也不方便把数据交给自己的 AI
- Gemini / ChatGPT 会写计划，但写不进手表
- 所以 Ferry 只做执行层：**计划进手表、数据回本地**

**怎么用：**

1. 到 GitHub Releases 下载 `ferry-0.3.5-arm64.pkg`，双击 → 输一次开机密码
2. 「应用程序」里双击 `Ferry.command`（或终端敲 `ferry`）
3. 把文件拖进窗口，回车

常用就几条：

```bash
ferry 歌.mp3
ferry ~/下载
ferry 完赛证书.jpg
ferry plan.json
ferry run brief run.gpx
ferry run metrics runs/
ferry                     # 什么都不加：一步一步问你
```

**先说清楚边界（避免踩坑）：**

- 目前只在 macOS + Forerunner 265 上完整验证过
- 传歌 / 写训练计划需要 USB 数据线（佳明 MTP）
- 不上云、不建账号、不内置 AI、不存对话
- Connect 上传走非官方通道，失效时会退回清单/人工录入
- 安装包未签名，第一次打开要去「隐私与安全性」点一次「仍要打开」

项目是 MIT 开源，仓库在 `github.com/qiaopengjun5162/ferry`。
如果你也有「计划写不进手表 / 歌传不进去 / 数据不知道喂给谁」的问题，欢迎试试，也欢迎告诉我卡在哪一步。

## 话题标签

`#佳明 #Garmin #跑步 #AI训练 #跑步计划 #运动手表 #macOS #开源项目 #效率工具 #数据整理`

## 评论区置顶（自己发）

> 仓库：github.com/qiaopengjun5162/ferry
> 最新版：v0.3.5（Release 里下载 `.pkg`）
> 只支持 macOS；传歌/课表需要 USB；未签名首次打开要允许一次。
> 不是 AI 教练、不做伤病预测；AI 计划可以用 `ferry workout --example` 看格式。
