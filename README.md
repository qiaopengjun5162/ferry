# Ferry

**把电脑上的东西送进佳明。**

装一次，之后在任何目录都能直接敲 `ferry`：

```bash
brew install libmtp     # 只有第一次要
make install            # 在源码目录里跑，装到 ~/.cargo/bin
```

如果装完提示找不到命令，按它最后一行说的，把 `~/.cargo/bin` 加进 `PATH` 即可。

```bash
ferry 歌.mp3            # 歌 → 手表
ferry 完赛证书.jpg       # 成绩单 → 佳明账号
ferry ~/下载             # 一个文件夹，它自己认里面是什么
ferry                   # 不加东西：把用法再打印一遍
```

只有这一句话、一个动作：**给它东西，它送到该去的地方。**

| 你丢给它 | 它认出来 | 送到哪 |
|---|---|---|
| mp3 / m4a / flac / wav / aac … | 歌 | 手表的 Music 目录 |
| gpx / tcx / fit / zip | 跑步记录 | 手表；没插表就先整理好文件 |
| jpg / png / heic … | 完赛证书 | 认出日期、项目、成绩，写进佳明账号 |

不经过佳明的云，不用开会员，也不用知道 MTP、FIT、TCX 是什么——那些是它该操心的事。

拿不准的情况它会当场说清楚：手表没插着就说没插着，格式不认识就说不认识，
要开会员才给的东西它不会假装能拿到。

## 插表（只在送歌 / 写运动记录时需要）

1. 关掉 Garmin Express 和 Garmin Connect 桌面版，它们会霸占手表
2. 数据线拔下来，等两秒，再插紧
3. 插上的瞬间盯手表屏幕，弹窗问「是否允许访问」就点允许
4. 没弹窗就下拉通知栏，点「文件传输」那一条

> Mac 本身不认 MTP，佳明要靠着 Garmin 软件把表切成 MTP 模式。
> 插上后工具仍说「没找到手表」时，先把 Garmin Express 打开再关掉，切一次模式就够。

## 三样东西分别怎么送

**歌。** `ferry ~/Music`，或者 `ferry ~/Downloads/某首歌.mp3`。
它只扫你给的那几个地方，不会翻整个家目录。同一首歌存了好几份只留一份；
flac / opus / aiff / ape 这类无损会先转成 192k MP3（要装 ffmpeg）。

**跑步记录。** `ferry ~/Downloads/咕咚`，文件夹也行。
咕咚、数字心动、Keep 导出的 GPX / TCX 都能认。手表没插着时，它先把文件整理好放在
`~/.ferry/runs/ready`。这时有两条路：插上表再把同一句话跑一遍（直接写进手表），
或者打开 https://connect.garmin.cn，点右上角的云朵图标 → 导入数据，把文件拖进去。

**成绩单照片。** `ferry 完赛证书.jpg`。全程在本机识别，图片不上传。
照片上没印日期的话，它会直接告诉你下一步：

```bash
ferry 完赛证书.jpg --date 2026-10-18 --start 07:30
```

认出来的比赛记在 `~/.ferry/runs/races-checklist.md`。
想让我直接写进佳明账号，先登录一次（密码只在你自己的终端里输）：

```bash
ferry run login
```

写成功会记下佳明返回的活动编号，同一场不会再写第二遍（要重来加 `--force`）。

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

产品判断写在 [docs/positioning.md](docs/positioning.md)，硬件实测记录在
[docs/hardware-test.md](docs/hardware-test.md)。

## 开发者

```bash
brew install libmtp
make build        # 编译出 target/debug/ferry
make test         # 单测
make verify       # 提交前跑这一条：格式 + 编译 + 严格 lint + 单测 + 端到端测试
make clean-help   # 看全部命令
```

构建要用的三个环境变量（libclang / brew 头文件 / 给 libmtp 写的 pkg-config 替身）
已经收进 Makefile，不用再手敲。

命令行只有一个入口：参数丢给 `src/route.rs` 认类型，再分给 `ship_music` / `ship_runs` / `ship_certs`。
`run login / key / check / cert / import / watch / connect / manual` 是内部命令，从帮助里藏起来了，
但如果需要（比如导不出文件、手动粘文字）仍然可以用 `ferry run --help` 看到。

给接手的人和 AI 的项目纪律写在 [AGENTS.md](AGENTS.md)——包括交互硬规矩、测试要求、
哪些坑已经踩过（真证书识别、改源码要重新 build）。工程做法参考了
[tyrchen/repoctl](https://github.com/tyrchen/repoctl)：统一 Makefile 入口、`-D warnings` 硬门槛、
每个真 bug 留一个具名回归测试。
