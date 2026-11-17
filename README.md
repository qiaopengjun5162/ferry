# Garmin 音乐管家

用 Rust 写的小工具，直接跟佳明手表对话传歌，绕开那个总卡死的 Garmin Express / Connect。

适用于 Garmin Forerunner 265 Music 这类支持本地音乐的机型（其他支持 MTP 的佳明表基本也能用）。

## 它能干什么

- 打开就看到手表的**总容量、已用、剩余、大约还能放多少首歌**
- **自动扫描当前用户家目录**里的所有音乐，不用手动指定文件夹：
  - 支持 mp3 / m4a / wav / aac / ogg / wma（佳明官方支持的格式）
  - 自动跳过程序代码、缓存、隐藏目录里的测试音频；小于 500KB 的提示音不传
  - **自动内容去重**：同一首歌存了好几份（哪怕文件名不同）只留一份，优先保留名字干净的那份
  - 也能用 `--dir` 只扫指定目录（给了 `--dir` 就不再扫家目录）
- 键盘勾选要传的歌，回车一键传：
  - **自动跳过已在手表上的歌**（文件名 + 大小都和手表上一致才算同一首）
  - **跨目录去重**：同一份内容已经在 Music 里了，就不会再复制进 Podcasts（除非手动勾选/`--force`）
  - **重名自动改名**：同名但内容不同的文件会存成 `名字 (2).mp3`，绕开佳明的「幽灵条目」bug
  - **传输有进度条**，界面不卡；传完自动刷新容量
  - **传完逐个核对**：重新读手表目录，确认每个文件真的落位（防止"接口说成功、文件却不在"）
- 三个目标目录随便切：`Music`（歌）/ `Podcasts`（播客）/ `Audiobooks`（有声书）
- 传完告诉你成功几首、失败几首；还能用 `clean` 预览/清空某个目录

## 先说一个重要坑：佳明的「幽灵条目」bug

某个文件名**一旦在手表上出现过**（哪怕你后来把它删了），再用同一个名字传进去，
手表会**静默丢弃**——不报错，文件就是不在。很多第三方传歌工具栽在这。

本工具的处理方式：每次传之前读一遍手表上现有的文件名，撞名就自动改成
`名字 (2).mp3`、`名字 (3).mp3`……所以你会看到手表里有带括号的重复名，
那不是程序抽风，是它在躲这个 bug。

## 安装

需要 macOS（Linux 也能编，未测）和 `libmtp` 系统库：

```bash
brew install libmtp        # 系统库，负责跟手表说 MTP
cd <本项目目录>
./build.sh --release       # 生成 ./target/release/garmin-music
```

想在任何目录直接敲 `garmin-music`：

```bash
cargo install --path . --root ~/.local
# 确保 ~/.local/bin 在 PATH 里
```

## 怎么用

### 第一步：让手表进入传歌模式（每次传歌前都要做）

1. 先把 Garmin Express（和 Garmin Connect 桌面版）关掉，它会霸占手表
2. 数据线**拔下来，等 2 秒，再插紧**
3. 插上瞬间盯手表屏幕，弹出连接提示就点确认
4. 手表 USB 模式保持 MTP（265 默认就是）

> Mac 本身不认 MTP，佳明要靠着 Garmin 软件的驱动把表切成 MTP 模式。
> 插上后如果本工具仍显示「未连接」，先把 Garmin Express 打开再关掉——它切一次模式就够。

### 第二步：运行

```bash
cd <本项目目录>
./build.sh --release          # 第一次先编译
./target/release/garmin-music
```

### 界面里怎么操作

| 按键 | 作用 |
|---|---|
| ↑ ↓（或 j k） | 上下移动 |
| 空格 | 勾选 / 取消当前这首歌 |
| a | 选中所有待传的歌 |
| n | 全部取消勾选 |
| 1 / 2 / 3 或 Tab | 切换目标目录：音乐 / 播客 / 有声书 |
| 回车 | 开始传输 |
| r | 重新读取手表状态（刚插好线时按一下） |
| q | 退出 |

列表右侧的标记含义：

- `(待传)` —— 本次会传
- `(手表已有)` —— 目标目录里已经有同名同大小的文件，跳过
- `(其他目录已有)` —— 这份内容已经在手表的另一个目录里（比如 Music 里有了），跳过；想再放一份进当前目录就手动勾上它（勾选即明确要传）
- `(已传过)` —— 本地记录里传过（可能你后来手动删了），跳过；想重传用 `--force`

## 命令行模式

```bash
./target/release/garmin-music --help                     # 全部用法
./target/release/garmin-music info                       # 手表容量 + 三个目录各有几首
./target/release/garmin-music scan                       # 列出扫描到的音乐（扫整个家目录）
./target/release/garmin-music plan                       # 预览：会传哪些、跳过哪些（不动手表）
./target/release/garmin-music send                       # 真正开始传（传到 Music）
./target/release/garmin-music send --folder podcasts      # 传到 Podcasts
./target/release/garmin-music send --folder audiobooks    # 传到 Audiobooks
./target/release/garmin-music send --force                # 忽略「已传过 / 已在手表」重传
./target/release/garmin-music clean --folder podcasts     # 预览某个目录里的文件
./target/release/garmin-music clean --folder podcasts --yes   # 清空该目录（真的要删才加 --yes）
./target/release/garmin-music scan --dir ~/Downloads      # 只扫这一个目录（可多次 --dir）
./target/release/garmin-music scan --dir=~/Downloads      # 也支持 --dir=路径 写法
```

`plan` 是空跑：只读手表、不改任何东西，适合先看看会传多少、空间够不够。

出错会正确报错：参数写错、没连手表、删除失败等，程序会以**非零退出码**结束（便于脚本判断），不会再"假装成功"。写ID3标签用的 ffmpeg 若卡住会在 120 秒后自动终止，不会挂死整个传输。

> **注意 `--dir` 的含义**：一旦给了 `--dir`，就**只扫你指定的目录**，不再扫整个家目录。
> 这是故意的——否则 `send --dir ~/Podcasts` 会把你整个家目录的歌又全传一遍。
> 想同时扫家目录 + 别的目录，就把家目录也写进 `--dir ~ --dir ~/Podcasts`。

## 听播客 / 学英语怎么放

佳明把三类内容分目录存放，行为不一样：

| 目录 | 适合放什么 | 特点 |
|---|---|---|
| `Music` | 歌曲 | 从头播，可以随机 |
| `Podcasts` | 播客、英语节目 | **记住播放进度**，下次接着听 |
| `Audiobooks` | 有声书、长课程 | **记住播放进度**，按章节切 |

所以「学英语」的内容建议传到 `Podcasts` 或 `Audiobooks`：
听到一半中断，下次进来能接着放，不会每次都从头开始。

> **重要：光放进 `Podcasts` 文件夹还不够。** 佳明是靠音频文件里的 ID3
> `genre`（流派）标签来决定"这是歌还是播客"的，缺这个标签的文件会被归到音乐，
> 甚至整个不显示——手表上就变成"没有可选择的播客"。
> 本工具在你传到 `Podcasts` / `Audiobooks` 时，会**自动复制一份并写入正确的
> genre 标签**（`Podcast` / `Audiobook`），不改动你的原始文件。
> 这一步需要 `ffmpeg`（`brew install ffmpeg`）；没装也能传，但手表可能仍归类不准，
> 命令行会给出提示。

播客音频的获取方式（本工具只负责最后一步"传进手表"）：

1. 手机上用播客 App 听到喜欢的单集 → 分享 → 导出音频文件，AirDrop 到 Mac
2. 或者订阅的播客有 RSS，用 `yt-dlp <RSS地址>` / 任意播客下载工具批量下到本地
3. 存到 `~/Podcasts/` 之类任意目录，然后：
   `./target/release/garmin-music send --folder podcasts --dir ~/Podcasts`

自动跳过已经传过的单集，所以每周把新单集丢进同一个文件夹，一条命令补齐即可。

## 编译 / 测试

```bash
./build.sh            # 编译（debug）
./build.sh --release  # 编译（release，快很多，日常用这个）
./test.sh             # 跑单元测试（18 个，不需要连手表）
```

`build.sh` 会把 libmtp 系统库的链接参数配好。这台 Mac 上 brew 装不上 pkg-config，
项目里放了 `scripts/pkg-config` 替身；若系统装了真正的 pkg-config 会自动优先用它。

**接真表的测试步骤**见 [`docs/hardware-test.md`](docs/hardware-test.md)：
从「进 MTP 模式」到「播客断点续播」逐步验证，附失败对照表。

依赖系统库：`brew install libmtp`。

## 代码结构（给想接手/扩展的人）

核心逻辑和界面是分开的，方便将来换底层库或接新平台：

```
src/
  lib.rs       对外 API + 模块组织
  model.rs     数据结构（不依赖任何 MTP 库）
  folder.rs    三个目标目录（Music / Podcasts / Audiobooks）
  config.rs    家目录/扫描目录/忽略规则（运行时获取，无写死路径）
  scanner.rs   全盘扫描 + 内容指纹去重（纯逻辑，有单元测试）
  plan.rs      传输计划：谁该传、谁该跳过、手表上叫什么名字（纯逻辑，有单元测试）
  sent.rs      已传记录（内容指纹落盘）
  tag.rs       给播客/有声书写 ID3 genre 标签（ffmpeg，复制不改原文件）
  device.rs    MusicDevice trait + libmtp 实现（换 MTP 库只改这里）
  tui.rs       终端彩色界面（可替换的壳）
  main.rs      命令行入口（可替换的壳）
```

设计要点：

- **分层**：`scanner` / `plan` 是纯逻辑，不碰 MTP，可以毫秒级单测；
  `device` 只认 `MusicDevice` trait；界面层只依赖 trait，不知道底层是 libmtp 还是别的。
- **判断"已传过"用内容指纹，不是文件大小**：两首不同的歌大小相同也不会误判。
  指纹 = 整首文件的 **SHA-256**（流式读取，不整首塞进内存）。用 SHA-256 而不是
  Rust 临时哈希，是因为记录要长期保存——后者会随编译器版本变化，升级后会让大批歌
  被误判成新歌重传。SHA-256 是固定标准，也便于将来读回校验内容是否传坏。
- **跳过判断以手表实况为准**：先比对手表上现有文件名和大小，本地记录只是补充。
  这样换电脑、删了 `sent.txt` 也不会重复传。
- **升级提示**：从旧版升级到 SHA-256 版本时，旧的 `sent.txt` 记录（旧算法）会被
  自动忽略，**第一次会重传一轮**；之后就稳定了。想手动强制重来可删 `~/.garmin-music/sent.txt`。
- **传输放后台线程**：MTP 传大文件很慢，界面靠 `mpsc` 收进度消息刷新，不会假死。
- **换底层 MTP 库**（比如纯 Rust 的 `mtp-rs`）：只需新增一个 `MusicDevice` 实现，
  其余模块一行不用改。
- **接新平台**（图形界面 / 服务 / 别的调用方）：直接调 `lib.rs` 暴露的 API，界面层整个换掉。

## 常见问题

**Q：`mtp-detect` 报 `No raw devices found`？**
手表没进 MTP 模式。打开 Garmin Express 让它识别一次（它会把手表切成 MTP），
然后**退出 Express** 再跑本工具。265 默认就是 MTP，但 macOS 需要佳明的驱动先"点一下"。

**Q：传完提示"成功"，手表里却找不到？**
就是上面说的幽灵条目。工具传完会**重新读一遍手表目录逐个核对**，没出现的会列在
「未出现在手表上」里，再跑一次 `send` 就会自动换个新名字重传。

**Q：手表明明还有空间，却提示空间不够？**
佳明的「剩余空间」包含系统分区占用，实际可用于音乐的会略少。按提示少勾几首即可。

**Q：播客传进去了，手表"播客"里却显示"没有可选择的播客"？**
佳明靠 ID3 `genre` 标签分类，不是靠文件夹。本工具传到播客/有声书目录时会自动
写入 `genre=Podcast` / `Audiobook`（用 ffmpeg，不改原文件）。如果没装 ffmpeg，
标签没写成，文件就被归到音乐里了——`brew install ffmpeg` 后重新 `send` 即可。

**Q：能传 FLAC / OGG / OPUS 吗？**
不能。佳明固件不支持这些解码，传进去也放不出声，所以本工具默认不扫它们。
要传就先转成 mp3 或 m4a。

**Q：为什么手表里出现一堆 `名字 (2).mp3`？**
那是自动改名在躲幽灵条目 bug，不是重复传。删掉旧的同名文件即可。

**Q：会不会误删我电脑里的歌？**
不会。本工具对本地文件只读，只有手表上会写文件，且只写 `Music`/`Podcasts`/`Audiobooks` 三个目录。

## 小提醒

- 手表上显示的歌名就是文件名（ID3 标签不影响显示的标题）
- 传歌时别拔线
- 想强制重传：`--force`，或删掉 `~/.garmin-music/sent.txt`
- FLAC / OGG / OPUS 这类佳明不支持，传进去也放不出来，本工具默认不扫（只扫官方支持的格式）
