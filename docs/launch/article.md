# Ferry：把东西送进佳明，把数据算回本地

![Ferry 封面](cards/card-01.png)

## 先说结论

**Ferry 是一个 macOS 本地小工具，服务的人很具体：**

- 已经有自己的训练计划来源（外部 AI、教练、Intervals.icu、自己的脚本或表格）的佳明跑者；
- 想把本地音乐可靠送进佳明 Music 手表的用户；
- 偶尔需要把旧跑步记录、完赛证书照片补进佳明的人。

它只做一件事：**可靠地送进去，可靠地算回来。**

- 送进去：歌、跑步记录、成绩单、训练计划 → 佳明手表 / Connect
- 算出来：跑完导出的 GPX / TCX / FIT → 本地摘要与训练指标（不联网、不上传）

不生成计划，不做 AI 教练；不经过佳明的云，钥匙在你手里。

---

## 三个真实痛点

1. **歌传不进 Music 表**：Garmin Express 卡死、切模式、自己找文件夹；好不容易传进去，手表还可能因为「同名文件删除过」静默丢弃。
2. **外部计划写不进手表**：AI 或教练已经排好课表，却只能在 Connect 里一项一项手动建，或者手抄。
3. **跑后数据不好喂给自己的 AI**：GPX / TCX / FIT 原始文件太大、格式不一，直接丢给 AI 既超上下文也泄露轨迹。

Ferry 不解决「今天该练什么」——那是 Garmin Coach、Keep、Gemini 或你教练的事。
Ferry 解决的是：**决定已经做好了，怎么落到手表上；跑完了，怎么把真实结果带回来。**

---

## 它能做什么

### 1. 训练计划 JSON → 手表

```bash
ferry workout --example > plan.json   # 拿模板改
ferry workout plan.json --dry-run     # 只校验
ferry plan.json                       # 写进手表「训练 → 训练计划」
```

- 支持 `ferry plan.json`（文件或文件夹里的合法计划 JSON 自动识别）；
- 非法 JSON 会说明具体原因（格式、校验、超过 1MB），并给模板命令；
- 写入后读回哈希校验，失败如实报告；已在 Forerunner 265 真机验证：写入后拔线重启，在「训练 → 训练计划」能看到。

### 2. 跑后数据 → 本地 JSON

```bash
ferry run brief run.gpx                 # 单次运动单行 JSON 摘要
ferry run metrics runs/ --as-of 2026-12-20   # CTL / ATL / ACWR / VDOT
```

- `brief` 默认不导 GPS，分段最多 20 段；缺心率写 `null`，不编造；
- `metrics` 本地 Rust 计算训练负荷与跑力指标；
- 两个命令只读本地文件、不联网、不上传。

### 3. 音乐 · 跑步记录 · 成绩单

```bash
ferry 歌.mp3            # 歌 → 手表 Music
ferry ~/下载             # 一个文件夹，它自己认类型
ferry 完赛证书.jpg       # 本机 OCR → 清单 / 佳明账号
ferry run check          # 官方只读接口核对
```

- 歌：内容去重、读回哈希、账本分配一次性文件名，绕开佳明的幽灵条目；
- 跑步记录：按开始时间和距离判重，整理成可拖入 Connect 的包，或转 FIT 写手表；
- 成绩单：本机 OCR 识别日期/距离/成绩，图片不上传；界面上没印日期时给 `--date` 补法；认不出宁可报错。
- 播放清单：`ferry run playlist ~/Music --name 晨跑` 生成佳明认得的 m3u8。

---

## 用自己的 AI 串起来（BYOK / 本地）

![AI 闭环](cards/card-05.png)

Ferry 不内置模型、不存对话、不联网调用 AI；它提供本地可调用的「手和脚」。

1. 让外部 AI 按计划 JSON 格式产出 `plan.json`（`ferry workout --example` 是模板）；
2. `ferry workout plan.json --dry-run` 本地校验；
3. `ferry plan.json` 写入手表；
4. 跑完导出 GPX / TCX / FIT：
   ```bash
   ferry run brief run.gpx --out brief.json
   ferry run metrics runs/ --out metrics.json
   ```
5. 把 `brief.json` / `metrics.json` 贴回你的 AI 会话，让它复盘或生成下一份计划。

**边界**：AI 只拿到你主动给它的摘要或指标；`brief` 默认不导 GPS；原始文件不用上传。
这条链路适合「AI 教练 / 训练负荷复盘」，不是伤病预测器——没有睡眠、HRV、主观疲劳、伤病史时，
任何外部模型也不该假装能预测伤病。

---

## 怎么安装

![三步上手](cards/card-06.png)

### 1. 双击安装包（推荐）

到 [GitHub Releases](https://github.com/qiaopengjun5162/ferry/releases) 下载
`ferry-0.3.5-arm64.pkg`，双击 → 输一次开机密码 → 完成。

- 安装 `/usr/local/bin/ferry`；
- 在「应用程序」里放 `Ferry.command` 双击入口；
- 不用改 PATH，不用装 Rust。

> 第一次打开会被 macOS 拦一下：包未签名（没有 99 美元/年的 Apple 开发者证书），
> 去「系统设置 → 隐私与安全性」点一次「仍要打开」即可。

### 2. 也可以只下 tar.gz

`ferry-0.3.5-arm64.tar.gz` 解压后把 `ferry` 放进 `~/.cargo/bin`。

### 3. 第一次使用

- 不插表也能用：成绩单识别、跑后 `brief/metrics`、`run check/list`；
- 传歌 / 写训练计划：关闭 Garmin Express、Garmin Connect 桌面版、OpenMTP 等会占用 USB 的程序 → 插线 → 手表点「允许」或选「文件传输」；
- 什么都不想记：双击 `Ferry.command`，把文件拖进去，回车。

---

## 为什么不直接用现成产品

| 你已有的选择 | 它擅长 | 它缺的 |
|---|---|---|
| Garmin Coach / 自带计划 | 免费、同步、动态调整 | 接不了任意外部计划；数据不便给外部 AI |
| Gemini / ChatGPT | 生成计划文字快 | 写不进手表、碰不到本机数据 |
| Keep / 健身 App | 课程、动作指导 | 封闭生态；不处理外部计划和设备文件 |
| Intervals.icu / TrainingPeaks | 专业课表与分析 | 云平台；本地处理与隐私诉求不同 |

Ferry 只占一个小缺口：**外部计划可靠进手表、跑后数据安全回本地。**

---

## 边界和实话

![边界](cards/card-08.png)

- 目前只在 **macOS + Forerunner 265** 上完整验证过；其他表型、其他系统未验证。
- 传歌、写训练计划、写活动到手表必须走 **USB / MTP**；蓝牙/Wi-Fi 直传不开放，也不逆向协议。
- 写 Garmin Connect 活动走非官方登录通道，佳明改版可能失效；失效时会退回「生成清单、手工录入」。
- 不伪造运动记录、不上云、不建账号、不做订阅、不内置 AI。
- 安装包未签名，首次打开需手动允许一次。
- 跑后指标是给外部 AI 或自己看的原料，不构成训练或医疗建议。

---

## 项目状态

- 版本：`v0.3.5`（2026-12-22）
- 测试：默认配置 677 条测试全过，行覆盖率 89.6% / 函数 90.7%
- `just verify`：默认 + libmtp 退路 + proof-honesty 全绿
- 连接判定：Kani + Lean + 228 组对账
- 源码与 Release：<https://github.com/qiaopengjun5162/ferry>

如果你也卡在「计划写不进手表 / 本地歌传不进去 / 跑完数据不知道给谁」，欢迎试用并反馈你卡在哪一步。
