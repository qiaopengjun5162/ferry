# Ferry

**把东西送进佳明，把数据算回本地。**

- **送进去**：歌、跑步记录、完赛证书、训练课表 → 佳明手表 / Connect
- **算出来**：跑完导出的 GPX / TCX / FIT → 本地摘要与训练指标（不联网、不上传）

源码：[github.com/qiaopengjun5162/ferry](https://github.com/qiaopengjun5162/ferry)

装一次，之后在任何目录都能直接敲 `ferry`。三种装法，按「你手上有什么」选：

### 1. 最省事：双击安装包（推荐给不写代码的人）

到 [Releases](https://github.com/qiaopengjun5162/ferry/releases) 下载
`ferry-*-arm64.pkg`，**双击 → 输一次开机密码 → 完成**。

它做两件事：把 `ferry` 放进 `/usr/local/bin`（那个目录本来就在系统命令搜索路径里），
并在「应用程序」里放一个 `Ferry.command` 双击入口。装完不用改任何配置：终端敲 `ferry`
或到「应用程序」双击 `Ferry.command` 都行。删掉也是这两个文件：
`sudo rm /usr/local/bin/ferry /Applications/Ferry.command`（以前用 `just install` 装过的，
`~/.cargo/bin/ferry` 还在，要一起删）。

> **第一次打开会被 macOS 拦一下。** 没买 Apple 开发者证书（99 美元/年），包是未签名的，
> 系统会说「无法验证开发者」。按提示去「系统设置 → 隐私与安全性」点一次「仍要打开」，
> 之后不再问。这一步绕不过去，只能花那 99 美元消掉。

### 2. 有 Rust 工具链

```bash
just install            # 装到 ~/.cargo/bin
```

如果装完提示找不到命令，把 `~/.cargo/bin` 加进 `PATH`（安装脚本最后一行会告诉你加什么）。

### 3. 只想要一个文件

下载 `ferry-*-arm64.tar.gz`，解压后放进 `~/.cargo/bin`：

```bash
mkdir -p ~/.cargo/bin
tar xzf ferry-v*-arm64.tar.gz -C ~/.cargo/bin
```

三种装法都**不需要先装 libmtp，也不需要 Homebrew 的 C 库**——送歌、写运动记录
走的是纯 Rust 的 MTP 实现，零系统依赖，也不往终端打英文日志。

`libmtp` 那套老实现留作退路，但**默认不编进来**（这也是为什么不用装 C 库）。
万一碰到某块表 pure 认不出来，装带退路的版本再切过去：

```bash
brew install libmtp     # 只有走退路才需要
just install-libmtp     # 装带老后端的版本
FERRY_MTP_BACKEND=libmtp ferry 歌.mp3
```

没装退路却设了 `FERRY_MTP_BACKEND=libmtp` 也不会卡住——会自动退回 pure。

```bash
ferry 歌.mp3             # 歌 → 手表
ferry 完赛证书.jpg        # 成绩单 → 佳明账号
ferry plan.json          # 训练课表 → 手表
ferry run brief run.gpx  # 跑后数据 → 本地摘要
ferry ~/下载              # 一个文件夹，它自己认里面是什么
ferry                    # 什么都不加：它一步一步问你
```

**送进去、算出来，都在本机做，不经过佳明的云。** 日常只要记住：
**给它东西，它送到该去的地方；跑完想算数据，敲 `ferry run brief` / `ferry run metrics`。**

## 不想记命令：双击就行

用 `.pkg` 安装的，直接到「应用程序」双击 `Ferry.command`。用源码装的，运行：

```bash
just shortcut           # 在桌面放一个 Ferry 图标
```

之后：**双击图标 → 把东西拖进弹出的窗口 → 回车**。三步，不用记住任何参数。

| 你丢给它 | 它认出来 | 送到哪 |
|---|---|---|
| mp3 / m4a / flac / wav / aac … | 歌 | 手表的 Music 目录 |
| gpx / tcx / fit / zip | 跑步记录 | 手表；没插表就先整理好文件 |
| jpg / png / heic … | 完赛证书 | 认出日期、项目、成绩，写进佳明账号 |
| plan.json | 训练课表（只认解析+校验都过的计划 JSON） | 手表的 Workouts 目录 |

训练计划直接把 `plan.json` 丢进来就行；要离线生成或只校验用 `ferry workout plan.json --out` / `--dry-run`。跑后数据用 `ferry run brief` / `ferry run metrics` 在本地算成摘要和训练指标——见下面「训练计划」「跑后数据」两节。

不经过佳明的云，不用开会员，也不用知道 MTP、FIT、TCX 是什么——那些是它该操心的事。

拿不准的情况它会当场说清楚：手表没插着就说没插着，格式不认识就说不认识，
要开会员才给的东西它不会假装能拿到。

## 插表（只在送歌 / 写运动记录 / 写训练计划时需要）

1. 关掉 Garmin Express、Garmin Connect 桌面版、OpenMTP、Android File Transfer 这类会独占 USB 的程序
2. 数据线拔下来，等两秒，再插紧
3. 插上的瞬间盯手表屏幕，弹窗问「是否允许访问」就点允许
4. 没弹窗就下拉通知栏，点「文件传输」那一条

> Mac 本身不认 MTP，佳明要靠着 Garmin 软件把表切成 MTP 模式。
> 插上后工具仍说「没找到手表」时，先把 Garmin Express 打开再关掉，切一次模式就够。
> 注意是**打开再关掉**——只开着不关，Express 会一直霸占手表，工具反而打不开。

手机也插着的时候不用拔——工具按厂商号 0x091e 认佳明，不会把歌传进手机。
USB 上认不出哪台是手表时，它会把这几个设备都列出来，让你自己看一眼，而不是猜一台。

**明明插着却说找不到，怎么查。** 分两层看，别猜：

```bash
ioreg -p IOUSB -w0 -l 2 | grep 091e          # 第一层：USB 上看得见表吗
mtp-detect 2>&1 | head                        # 第二层：系统 MTP 工具认得吗
```

- 第一层没有 → 线或口的问题。有些线只能充电不能传数据，插上电脑也认得出设备，
  但 MTP 永远起不来。换一根确认能传数据的线，或换一个 USB 口。
- 第一层有（`091e` 在）、第二层说 `No raw devices found` → 表在 USB 上，但没用 MTP
  应答。先按上面 2～4 步重插、点允许；再打开 Garmin Express 让它切一次模式后**关掉**。

还不行就看 libmtp 自己的话，它会说卡在哪一步：

```bash
LIBMTP_DEBUG=255 mtp-detect 2>&1 | grep -iE "stalled|error|claim|permission"
```

看到 `pipe is stalled` 意思是「电脑问了 MTP 的话，表把门关上了」——到这一层就不是
Ferry 代码的问题了（系统自带的 `mtp-detect` 也一样）。到这一步该换线、换口、换台
电脑验证，排除线材和接口。

## 东西分别怎么送

**歌。** `ferry ~/Music`，或者 `ferry ~/Downloads/某首歌.mp3`。
它只扫你给的那几个地方，不会翻整个家目录。同一首歌存了好几份只留一份；
flac / opus / aiff / ape 这类无损会先转成 192k MP3（要装 ffmpeg）。

**跑步记录。** `ferry ~/Downloads/咕咚`，文件夹也行。
咕咚、数字心动、Keep 导出的 GPX / TCX 都能认。手表没插着时，它先把文件整理好放在
`~/.ferry/runs/ready`。这时有两条路：插上表再把同一句话跑一遍（直接写进手表），
或者打开 https://connect.garmin.cn，点右上角的云朵图标 → 导入数据，把文件拖进去。
写进手表后要**拔线、把手表重启一次**，「历史记录 → 活动」里才会出现——这一步已经在
真机上验过（Forerunner 265）。

不插表也能进账号：`ferry run connect ~/Downloads/咕咚`（先加 `--dry-run` 看一眼要传哪些）。
它传完**不会立刻说成功**——佳明只回一句「收下了」，文件还在后台处理。所以 Ferry 会
回头去活动列表里查一遍，查到哪几条、编号多少，才报哪几条到了：

```
上传完成：成功 0 个，失败 0 个，跳过 0 个（已存在）
  其中 1 个佳明只说「收下了，在后台处理」——接着去列表里核对
  已确认  2026-11-29 06:00 跑步 · 11:00 · 1.805 km  · 编号 667626940
核对通过：1 场都已在 Connect 里查到
```

**成绩单照片。** `ferry 完赛证书.jpg`。全程在本机识别，图片不上传。
照片上没印日期的话，它会直接告诉你下一步：

```bash
ferry 完赛证书.jpg --date 2026-10-18 --start 07:30
```

日期读不出来，通常只有这三种情况：

| 看到的样子 | 为什么 | 怎么办 |
|---|---|---|
| 日期那行根本没被读出来 | 日期压在红章上，红字机器分不出 | `--date` 补，官方赛期一查就有 |
| `20269月19日` | 「年」印得太淡被吞了，年份和月份粘在一起 | 新版能自己拆开，不用管 |
| `4026年6月23日` | 数字被认错了（年份、日子都不对） | 只能 `--date`。宁可报错，也不按错的日期记 |

起跑时刻没印在证上时，`ferry` 会按统一的默认值填，并在填写提示里标明「按默认」——
它不会假装那是从照片上认出来的。

认出来的比赛记在 `~/.ferry/runs/races-checklist.md`。
想让我直接写进佳明账号，先登录一次（密码只在你自己的终端里输）：

```bash
ferry run login
```

写成功会记下佳明返回的活动编号，同一场不会再写第二遍（要重来加 `--force`）。

## 送完了，怎么确认真的送到了

「屏幕说成功」和「真送到了」是两件事。这里每一类都有各自的硬证据，不用靠感觉：

| 送的是什么 | 硬证据 | 你没看见证据时 |
|---|---|---|
| 歌 | 传完把文件**从手表读回来逐字节比对哈希**，一致才算成功 | 屏幕会单列「没验上」，不会混进「都送进去了」 |
| 运动记录 → 手表 | 读回哈希一致 **+ 拔线重启后「历史记录 → 活动」里看得见** | `ferry run status` 看本地账本记了几条 |
| 运动记录 → 账号 | **回活动列表里查到那一条 + 编号**（202 只代表「收下了」） | 没查到的不会记进账本，下次重传 |
| 训练计划 → 手表 | 读回哈希一致 **+ 拔线重启后「训练 → 训练计划」里看得见** | 屏幕会打印写入目录和失败原因 |
| 成绩 → 佳明账号 | 佳明返回的**活动编号**（如 `667517444`） | `ferry run check` 用只读接口回头核一遍 |

`ferry run check` 会拿你的成绩单和线上活动列表对：同一天、距离差 500 米内就算同一场，
时长只做参考（手动录入时净成绩和枪声成绩差几十秒，不该因此判成「没加」）。
它优先用官方只读接口；没配密钥但有登录态也能核，只是会标一句「非官方通道」。

**官方 API 能做什么、不能做什么（2026-11-30 核对）。** 佳明现在有正式的
[Garmin Connect Personal API](https://developer.garmin.com/gc-developer-program/personal)：
在 Connect 网页生成个人密钥，换一个 24 小时的令牌，**只能读**（官方原话 pull only）。
密钥可选 30 天 / 90 天 / 180 天 / 一年到期；令牌不支持 refresh，到期就拿同一个密钥
重新换一个——项目已经这么做了。官方服务器有 `.com` 和 `.cn` 两个；本项目实测国内账号
用 `.com` 能读，需要切换时设 `FERRY_PERSONAL_BASE`（或 `GARMIN_PERSONAL_API_BASE_URL`）。

官方[开发者计划](https://developer.garmin.com/gc-developer-program/overview/)里的
Business / Starter / Enterprise 是给组织接入的，推送方向是「佳明把数据推给你」，
**不是「你把活动写进佳明」**。所以结论很干脆：

- `ferry run check` / `run list` 走官方只读接口，最稳；
- 上传活动仍走非官方的 App 登录通道，失败就退回网页导入，不假装它是官方接口。

**App 里显示 42.2，不是数据错了。** 佳明的 App 只留一位小数，
42.195 被它四舍五入成 42.2；半马同理，21.0975 显示成 21.1。
账号里存的是整米数（42195.0 / 21097.5），`ferry run check` 打印的也是完整值——
取整发生在佳明的客户端，Ferry 改不了，也不需要改。

登录只需一次：佳明的令牌约 18 小时就过期，Ferry 会在到期前自己用 refresh token 续，
续完写回本机——所以「登录一次就够」不是客套话。长期不用（约一年）才会要求重登。

**账号里那些你没跑过的记录。** 手表误触、别的 App 同步、或者拿 ferry 做测试，
都可能往账号里塞一条。`ferry run list` 把最近一段时间的活动全列出来，并标出哪几条是
ferry 导的：

```bash
ferry run list              # 最近 30 天
ferry run list --days 7     # 只看最近一周
```

没标 ↑ 的那些，账本里没有记录：多半是手表自己记的、或者别的 App 写的
（ferry 导过但账本被清掉的话也会落到这里）。它只敢下这个结论——
佳明的 `isManualActivity` 区分不出「你手动录的」和「第三方写进去的」，拿它当依据只会骗人。

**传错了怎么办。** 先看清楚要删的是哪一条，再动手：

```bash
ferry run rm 667520585          # 只列出来，什么都不删
ferry run rm 667520585 --yes    # 备份详情后删掉
```

删之前会把那条活动的原始详情存到 `~/.ferry/deleted/<编号>.json`，备份写不下来就不删。
3 公里以上、15 分钟以上的记录会单独标一句「像真实跑步」——那多半是你真想留的，
别看走眼。编号从哪来？`ferry run check` 每场都会打印，`ferry run list` 每条都带。

歌、跑步记录、成绩单之外，训练计划和跑后数据也能走本地这一侧——见下面「训练计划」「跑后数据」两节。

## 训练计划：写一份课表，送进手表（已在 Forerunner 265 真机验证）

把一份结构化计划（JSON）编译成 FIT workout，送进手表的 `Workouts` 目录，在表上「训练 → 训练计划」里执行。计划由你自己写或外部 AI 生成，Ferry 只负责校验、编译和写入——**不内置 LLM，也不存对话**。

```bash
ferry workout --example > plan.json        # 拿一份能直接改的模板
ferry workout plan.json --dry-run          # 只校验、只在内存里编译，不写文件不送表
ferry workout plan.json --out plan.fit     # 离线生成 FIT 文件（不碰手表）
ferry plan.json                            # 写进手表 Workouts（和 ferry workout plan.json 一样）
```

直接给计划 JSON 文件（`ferry plan.json`）也会自动认出来写进手表；`ferry workout` 留给离线生成 / 只看校验的场景。要插表，见下面「注意」。

计划 JSON 必须有 `name`（计划名，会显示在手表上）和 `steps`（至少一步）；`sport` 可省略，当前只支持 `running`：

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

每一步的 `type` 是 `"time"`（配 `seconds`，秒）或 `"distance"`（配 `meters`，米）。同一份计划还能导出成可贴进 Intervals.icu 的课表：`ferry workout plan.json --format intervals`。

你应该看到：

- `--dry-run`：`--dry-run：计划「…」合法，编成 N 字节的 FIT workout，没写文件也没送表。`
- `--out`：`计划「…」编好了：plan.fit（N 字节）`，目标文件存在，开头第 8~12 字节是 `.FIT` 魔数。
- 写入：打印写入的目录与结果；已在 Forerunner 265 上写入并拔线重启，在「训练 → 训练计划」里看到计划名（2026-12-21 验证通过），步骤见 [docs/hardware-test.md](docs/hardware-test.md)。

注意：

- 写入前先用 `--out` 离线生成一遍，确认计划能编出 FIT；再按「插表」一节把表切到 MTP 模式。
- 这一步已在 Forerunner 265 上验证：屏幕说成功之后，拔线重启在手表「训练 → 训练计划」里亲眼看到了计划名。屏幕说成功但重启后看不到，仍按失败算。
- 传不进去先确认手表是 MTP 模式（USB 为 `091e:50a1`；`091e:0003` 是 Garmin USB 模式，不是 MTP，Ferry 会最多等 5 秒再明确报错），再检查数据线/口、重启手表；最后才试 `FERRY_MTP_BACKEND=libmtp ferry workout plan.json`（需装带 libmtp 退路的版本）。

## 跑后数据：把运动算成指标和摘要

跑完从手表 / App 导出的 GPX / TCX / FIT，不用上传到任何服务，本地就能压成给 AI 复盘用的原料：

```bash
ferry run brief run.gpx                              # 单次运动单行 JSON 摘要
ferry run brief runs/ --out brief.json               # 多条合在一个数组里，写文件
ferry run metrics runs/ --as-of 2026-12-20 --out metrics.json   # 负荷/体能/VDOT 指标
```

- `ferry run brief`：每次运动一行 JSON（运动类型、开始时间、距离、时长、配速、心率、每公里分段、来源文件名）。默认**不导 GPS 轨迹**，要稀疏采样才加 `--samples N`；分段最多输出 20 段，可用 `--max-splits` 调。
- `ferry run metrics`：本地 Rust 计算 CTL / ATL / ACWR / VDOT（42/7 天指数加权负荷；VDOT 取近 180 天最好一场），`--as-of YYYY-MM-DD` 指定算到哪天。
- 两个命令都**只读本地文件、不联网、不上传**；输出是给外部 AI 会话或你自己看的原料，Ferry 本身不调用模型，也不构成训练或医疗建议。
- `--out` 写文件时会打印 `写了 N 条摘要到 …` / `写了 N 次运动的指标到 …`；目录里没有记录时会直说 `没读到运动记录。给 GPX / TCX / FIT 文件或文件夹。`

## 接自己的 AI：出计划 → 进手表 → 跑完再喂回去

Ferry 不内置模型、不存对话、不联网调用 AI；它提供的是本机可调用的「手和脚」。用自己的 AI（ChatGPT / Claude / 本地模型 / 自己写的脚本）可以这样串：

1. 让外部 AI 按「训练计划」一节的格式产出 `plan.json`（或先 `ferry workout --example > plan.json` 当模板）
2. 本地校验：`ferry workout plan.json --dry-run`
3. 插表写入：`ferry plan.json`（或先 `--out plan.fit` 离线生成）
4. 跑完把手表 / App 导出的 GPX / TCX / FIT 丢给 Ferry 算：`ferry run brief run.gpx --out brief.json`、`ferry run metrics runs/ --out metrics.json`
5. 把 `brief.json` / `metrics.json` 贴回你的 AI 会话，让它解释或生成下一份 `plan.json`

边界：外部 AI 只拿到你主动给它的摘要或指标；`brief` 默认不导 GPS，原始文件不用上传，Ferry 不替你做训练或医疗判断。这条链路适合「AI 教练 / 训练负荷复盘」，不是伤病预测器——没有睡眠、HRV、主观疲劳、伤病史这些输入时，任何外部模型也不该假装能预测伤病。

## 播放清单：把歌单文件放到最后

```bash
ferry run playlist ~/Music --name 晨跑                  # 默认写到 ~/.ferry/playlists/晨跑.m3u8
ferry run playlist ~/Music --name 晨跑 --out ./lists
```

它按目录里的歌生成佳明认得的 `#EXTM3U` 清单：每行 `0:/MUSIC/…` 绝对路径、CRLF 换行。上传前 Ferry 会把播放清单排到设备目录最后，避免部分设备忽略清单、或把路径写坏留下「幽灵歌单」。

你应该看到：`写了 N 首歌的清单：…（N 字节，绝对路径 + CRLF）`。注意命令在 `run` 下面（不是顶层 `ferry playlist`）；清单本身只是一个文件，不替代传歌。如果还要让 Ferry 送这些歌，它会在传之前给每首歌重新分配文件名，清单里的名字要对烧完的名字才有效——命令也会把这条限制打出来。

## 桌面原型（可选，不随主程序安装）

`gui-prototype/` 是一个独立的 Rust crate（eframe/egui）：把文件拖进窗口，再调本机同一个 `ferry` 命令，原样显示输出。它不是 `ferry` 的子命令，**不随主程序安装**，也不纳入 `just verify`。想试的话需要本机有 Rust 工具链，启动方式和 `FERRY_BIN` 用法见 [gui-prototype/README.md](gui-prototype/README.md)。

## 为什么要给文件改名

佳明手表有个坑：**某个文件名一旦在手表上出现过**，哪怕你后来删了，
再用同一个名字传进去，手表会静默丢弃——不报错，文件就是不在。

Ferry 给每个文件分配一个**从没用过的新名字**，比如 `晴天-pl000042.mp3`，
传之前就记进账本，传完把文件**从手表读回来逐字节比对哈希**，一致才算成功。
所以手表里的歌名都带 `-pl000042` 这样的尾巴——那不是乱码，是这个文件这辈子只用一次的名字。
传到一半断电也没事：名字作废不会复用，下次会用新名字重传。

## 都存在哪

全部在本机 `~/.ferry/`：

- `sent.txt`：传过的文件指纹，用来跨目录去重
- `ledger-<序列号>.jsonl`：文件名账本和读回校验结果
- `runs.jsonl`：运动记录账本
- `runs/races.json` + `runs/races-checklist.md`：认出来的比赛
- `runs/ready/`：整理好、等导入的文件
- `connect.json`：佳明登录态；`personal-api-key`：官方只读密钥

## 边界

- 不上云、不建账号、不托管任何用户文件。密钥和登录态全在本机。
- 不伪造设备记录。不做「重放轨迹在表上生成一场马拉松」——那会污染训练负荷和 PR。
- 官方接口只读就只读。写活动的通道是非官方的，失败时一定退回到「生成清单、人手填」。
- 不做订阅、不做 SaaS。
- 训练计划由你自己写或由外部 AI 生成；Ferry 只负责校验、编译 FIT 和送进手表，**不内置 LLM、不存对话**；写入 Workouts 已在 Forerunner 265 上验证（2026-12-21）；连接判定按 `libmtp` / `GarminSync` 的 Garmin USB 模式事实做成纯状态机，并有 Kani、Lean 与穷举证据（见 [docs/connection.md](docs/connection.md)）。
- `run metrics` / `run brief` 只在本地读文件并计算，不联网、不上传；指标是给外部 AI 或自己看的原料，不构成训练或医疗建议。
- `gui-prototype/`、`zkp-prototype/` 是独立 crate，不进入主程序依赖；ZKP 原型只证明计算完整性、**不能防作弊**；Lean 4 证明位于外部仓库，本仓库只引用路径与定理数量。

## 为什么没有网页，也没有小程序

这个问题值得正面回答，因为它不是「暂时没做」：

| 要做的事 | 需要什么 | 小程序 / 网页能做吗 |
|---|---|---|
| 把歌传进手表 | USB 数据线 + 文件系统 | **不能**。浏览器和小程序都碰不到 USB |
| 把跑步记录写进手表 | 同上 | **不能** |
| 把训练计划写进手表 | 同上 | **不能** |
| 把成绩写进佳明账号 | 你的佳明账号密码 | **不该**。让人在小程序里输第三方密码，等于把最敏感的东西交给最不可控的地方 |

更关键的是：一旦做成网页或小程序，就必须有一台服务器。你的音乐列表、成绩单照片、
佳明密码都得先上传到那台机器上——这和「所有东西都留在本机」是直接冲突的，
不是取舍，是反的。

所以它注定是一个装在电脑上的小东西。真正该修的不是「给它套个网页」，
而是**让你不需要看懂命令行**：双击图标、拖进去、回车。这就是 `just shortcut` 干的事。

产品判断写在 [docs/positioning.md](docs/positioning.md)，硬件实测记录在
[docs/hardware-test.md](docs/hardware-test.md)。

## 开发者

```bash
just build        # 编译出 target/debug/ferry（纯 Rust，零系统依赖）
just test         # 单测
just verify       # 提交前跑这一条：默认 + libmtp 两条配置，各自编译/lint/测试
just mutants      # 变异测试：故意改坏源码，看测试抓不抓得住（慢，别每次跑）
just bench-fit    # FIT 解码基准：5 万点，输出中位/最快耗时（N=200000 加量）
just deck         # 从 docs/deck 里的 slides/*.slide 重建那份 PPT
just deck-check   # PPT 和 slides 还对得上吗（两分半）
just clean-help   # 看全部命令
```

**注意**：`just verify` 会连 libmtp 退路那条一起验，所以跑它仍需要
`brew install libmtp`；但普通的 `just build` / `just test` / `just install`
不需要——只有开那条 feature 才碰 C 库。

那份项目介绍的 PPT 也是这么管的：`slides/*.slide` 是源文件，`.pptx` 是拼出来的产物。
改内容改 `.slide` 再 `just deck`，别手改 pptx——手改的下次重建就没了。

`just mutants` 值得单独说一句：它会往代码里塞小错误（把 `+` 改成 `-`、删掉一个 `!`），
然后看测试会不会失败。**抓不住的，说明那段代码根本没有测试在验证。**
`just FILE=src/route.rs mutants` 只测一个文件，几十秒到两分钟。
注意 just 的赋值要写在配方名前；老的 `make mutants FILE=src/route.rs` 仍然能用
（Makefile 只是转发到 justfile 的兼容壳）。

已经判定为「改了行为也不变」的变异记在 `.cargo/mutants.toml`，每条都写了
为什么等价、什么情况下这条不成立。所以跑完剩下的每一条都该有说法，
不该出现「这个我上次看过，没事」这种跳过。

`just bench-fit` 是给「这次改完更快了吗」用的：同一份 5 万点 FIT 反复解码，
输出中位和最快耗时。**同一份代码连跑两次能差 8%**，差得比这小的改动就别报百分比了。

连接判定另有三层形式化证据：`just formal-check` 跑 Lean 独立规格与全称定理
（`formal/connection/`）、Kani 有界模型检查（`proofs/connection_kani.rs`）、228 组
Lean↔Rust 对账，以及 `proof-honesty` 四方核对门禁（承诺 ↔ 证据 ↔ 源码 ↔ 文档台账，
含 14 个必须能红的负向样本，以及 expected_kani / proof-receipt 绑定）。说明和诚实边界见 [docs/connection.md](docs/connection.md)。

libmtp 退路要用的三个环境变量（libclang / brew 头文件 / 给 libmtp 写的
pkg-config 替身）已经收进 justfile，不用再手敲；默认纯 Rust 编译根本不碰它们。

原型与形式化资产不在主程序依赖里：

- `gui-prototype/`：独立 crate，启动与 `FERRY_BIN` 用法见
  [gui-prototype/README.md](gui-prototype/README.md)；`cargo check --manifest-path gui-prototype/Cargo.toml`
  是可选自检，不纳入 `just verify`。
- `zkp-prototype/`：独立 crate，边界与「不能防作弊」说明见
  [zkp-prototype/README.md](zkp-prototype/README.md)。
- Lean 4 证明：位于外部路径 `/Users/qiaopengjun/Code/Lean/ZkProof/ZkProof/FerryWorkout.lean`，
  共 15 条 `^theorem`；本仓库不复制、不修改、不新增 tactic `sorry`（该文件第 12 行注释文字含
  `sorry` 字样，核对时按定理与 tactic 判定，不按裸 `grep sorry`）。
- 真机验证记录：`docs/hardware-test.md` 的「训练计划（Workouts）写入（真机验证通过，2026-12-21）」含 7 步命令、
  预期现象、失败五步处置与回退命令。

命令行只有一个入口：参数丢给 `src/route.rs` 认类型，再分给 `ship_music` / `ship_runs` / `ship_certs`。
`run login / key / check / cert / import / watch / connect / rm / manual` 是内部命令，从帮助里藏起来了，
但如果需要（比如导不出文件、手动粘文字）仍然可以用 `ferry run --help` 看到。
`ferry run metrics` / `ferry run brief` / `ferry run playlist` 也属于 `run` 子命令，`ferry run --help`
可见；顶层帮助仍不出现 `playlist`（既有隐藏策略不变）。

给接手的人和 AI 的项目纪律写在 [AGENTS.md](AGENTS.md)——包括交互硬规矩、测试要求、
哪些坑已经踩过（真证书识别、改源码要重新 build）。工程做法参考了
[tyrchen/repoctl](https://github.com/tyrchen/repoctl)：统一 justfile 入口（Makefile 只留兼容壳）、`-D warnings` 硬门槛、
每个真 bug 留一个具名回归测试。

产品规格与技术文档：定位 [docs/positioning.md](docs/positioning.md)、
需求与验收 [docs/spec.md](docs/spec.md)、技术设计 [docs/design.md](docs/design.md)、
任务台账 [docs/tasks.md](docs/tasks.md)、发布物料 [docs/launch/README.md](docs/launch/README.md)。
