# Ferry · 项目纪律（给接手的 AI / 人）

## 一句话

**把电脑上的东西送进佳明。** 塞不进这句话的功能，就是另一个产品，不要往这里加。

## 最高优先级：不早停

用户反复说「继续」时，不要重复解释「做不了」，也不要再抛一个要用户执行的脚本。
先把「还缺什么、谁来做、我交付什么」讲清楚，能自己做完的就做完。
声明完成前自问：真的做完了，还是只是第一版？有疑虑就再来一轮。

## 代码结构（2026-11-30 拆完，别再堆回千行单文件）

凡是「一件事一个文件」的地方就别合并；再往一个文件里塞第二件事之前先想清楚。

```
src/
  lib.rs           模块入口（activity/cert/connect/…都在这层声明）
  activity/fit.rs    FIT 的公共壳：纪元换算、crc16、`pub use encode/decode`
  activity/fit/encode.rs  把活动写成 .fit（缺数据写 invalid，绝不补 0）
  activity/fit/decode.rs  把 .fit 读成活动（不认识的记录宁可报错）
  activity/fit/tests.rs   两侧的测试 + `data_messages()`（独立的第二解码器）
  cert.rs          成绩单：Line / Certificate / group_rows / extract
  cert/fields.rs     从文字里抠距离、成绩、赛事、日期（结构判据都在这）
  cert/ocr.rs        调 OCR 二进制、编译缓存
  cert/store.rs      races.json 读写（重复识别是覆盖，不是追加）
  cert/render.rs     待填清单 / 可打印对账单
  connect.rs       Connect：Region / Tokens / Client 与登录主流程
  connect/auth.rs     DI OAuth 换票、refresh 续期、安卓 App 请求头
  connect/upload.rs   发文件 + 判读回执（202 不算成功）
  connect/records.rs  读详情 / 删记录 / 上传后回列表核对
  connect/manual.rs   手动添加活动的表单字段
  main.rs          只有：参数定义、main、real_main、测试（331 行）
  cmd/run.rs         `ferry run …` 每个子命令干什么
  cmd/ship.rs        送东西：音乐、跑步记录、成绩单（含向导）
  cmd/util.rs        登录、提问、序列号哈希、读账号的通道选择这类小工具
  device/mod.rs      MusicDevice trait、后端选择、本地哈希
  device/libmtp.rs   调系统 libmtp 后端（显式退路，FERRY_MTP_BACKEND=libmtp）
  device/pure.rs     纯 Rust 后端（mtp-rs + nusb，默认）
```

`main.rs` 里的 `RunOptions` 是为了避开 `cli.command` 的部分移动：要传开关就
传这个结构体，别把整个 `Cli` 借进去。

### 设备层有两套实现，改一处就要改两处

`MusicDevice` 底下有 `pure`（默认）和 `libmtp`（显式退路）两份。
2026-11-30 在真表（Forerunner 265）上把读、写两条都验过一致才切了默认：
`examples/mtp_probe.rs` 并排读两边，`examples/pure_write_test.rs` 用默认后端
传一首→逐字节读回校验→删掉，净效果为零。**给 trait 加方法必须两边都实现**，
否则设 `FERRY_MTP_BACKEND=libmtp` 那条退路会在用户手里才炸。

**默认编译零系统依赖**（2026-11-30 落地）：`libmtp-rs` 是 optional 依赖，
只有 `libmtp` feature 才编进来（`Cargo.toml` 的 `[features]`）。默认 `just build`
/ `just test` / `just install` 不碰 libmtp、libclang、pkg-config 替身，任何人
clone 下来一条 `just install` 就能装。**但退路不能因此腐化**：`just verify`
会跑两条配置——默认 + `--features libmtp`——两条都绿才算绿。给 trait 加方法
只改了 `pure.rs` 就提交，会在 `verify` 的 libmtp 那条当场报出来。
要装带退路的版本用 `just install-libmtp`（先 `brew install libmtp`），
运行时照旧 `FERRY_MTP_BACKEND=libmtp`。没编退路却设了该变量会安全退回 pure。

佳明表的 **PID 会变**：`091e:0003` 是充电态（MTP 起不来，libusb 报 pipe stalled），
`091e:50a1` 才是 Forerunner 265 的 MTP 模式。判断表有没有进 MTP 看 PID，别看
`bDeviceClass`（佳明自定义 MTP 是 255，标准 USB 类号判据在这里不成立，踩过）。

纯 Rust 那份用 `pollster::block_on` 把 async 的 mtp-rs 桥成同步（上层是命令行，
不需要并发），别为此引入 tokio。另外 mtp-rs 的 `upload` 要的是
`Stream<Item = Result<Bytes, std::io::Error>>`——是 `std::io::Error`，不是它自己
的 `Error`，文档页上看不出来，签名在源码里。

**「挑哪台设备、挑哪块存储」不写在两份实现里**，只在 `device/mod.rs`：
`find_garmin`（按厂商号 0x091E → 厂商名 → 产品名）和 `pick_storage_index`
（可写 → RAM 类 → 剩余空间）。两个后端各自把自己的结构映射成 `UsbId` /
`StorageFacts` 再调它。加新规矩先想能不能放进这两处，别在 `libmtp.rs` 里改一半。

这两条都是真会出事的地方：

- **不能「打开第一台」**。同时插着手机和表时，枚举到的第一台常常是手机，打开它
  就会把歌传进手机。认不出来又只有一台时才照旧打开（老行为）；两台以上认不出
  就报错并列清单，别猜。
- **存储要可写优先，但不能因为「全报只读」就提前失败**。挑一台继续，让写入那一
  步报真因——提前报「没有可写空间」反而看不出是固件说错了还是真满了。

## 交互硬规矩

- 用户是不耐烦的小白。报错先说「下一步该做什么」，技术细节（MTP、OAuth、FIT）放括号。
- 认不出输入时，当场给一条能直接复制的下一条命令，不要让用户翻文档。
- 「没插手表」「没登录」不算失败，算「还差一步」，最后统一说清楚。
- **能当场问的就别把人赶走**：需要登录才能继续时，在真终端里直接问一句（`ask_yes`），
  不要让人去跑第二条命令再回来。
- **向导和命令行走同一条路**：`ferry` 裸跑进 `guide()`，它调的是 `send_things()`，
  和 `ferry <东西>` 一模一样。改交互时两边一起想，否则迟早说法不一致。
- 交互只在真终端里做（`stdin().is_terminal()`）。管道、脚本、CI 里必须能无声跑完，
  绝不能卡在等输入上。

## 开发流程

- **所有自动化走 justfile**，不要新建散落的 shell 脚本。新检查/构建步骤加 recipe。
  Makefile 只剩一层兼容壳，旧命令仍能用，但别往里加配方——两份会漂移。
- 改了代码要真正让人用上：`just install` 会编 release 并装进 `~/.cargo/bin`。
  别只在 `target/debug/ferry` 里验证——用户不会 `cd` 到项目目录敲相对路径。
- 提交前跑 `just verify`（格式 + 编译 + `clippy -D warnings` + 全部测试）。这是硬门槛。
- 改动要**按影响范围验证**：只改文档就别跑全套构建；改了 Rust 代码或 Cargo.toml 才跑 `just verify`。
- 不要 `cargo clean`（构建产物有环境绑定的 libmtp 绑定，重建很慢）。
- 生产代码里不写 `unwrap()` / `expect()` / `panic!`；错误用 `?` 和 `.context(...)` 带原因往上传。
  这条**不是靠自觉**：`src/lib.rs` 和 `src/main.rs` 顶上写了
  `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`，
  `just lint` / `just verify` 会当场报错。测试代码自动放行，随便断言。
  ```
  写文档里的规矩模型会忘，写成编译期的 deny 它忘不掉。
  ```

## 演示稿：`slides/*.slide` 是真相，`.pptx` 是产物

`docs/deck/Ferry-项目介绍/` 里那 13 个 `.slide` 是源文件，`Ferry-项目介绍.pptx`
是从它们拼出来的。**别手改 pptx**：改了下次重建就没了，而且没人看得出来。

- 改内容 → 改 `slides/NN.slide` → `just deck`（要 editor_sdk 在 `localhost:39099`）。
  重建先写临时文件，成功才覆盖，中途失败旧 pptx 一个字节都不动。
- 想确认两边还对得上 → `just deck-check`（两分半，逐页比文字和坐标）。
- **别用 `git diff` 判断 pptx 有没有变**：每次重建内部 id/时间戳都不同，字节永远不一样，
  但内容一致。要看差异就 `slidep inspect` 导出 markdown 再 diff。
- 每页导出的 markdown 带元素坐标（`左上 60,60；右下 243,77`），所以 deck-check 连
  排版挪位都抓得住，不用靠肉眼看截图。

## 测试

分两层，缺一不可：

| 层 | 在哪 | 测什么 |
|---|---|---|
| 单元 | 各模块 `#[cfg(test)]` | 纯函数：解析、判重、渲染 |
| 端到端 | `tests/cli.rs` | **跑真二进制**，看用户屏幕上会出现什么 |

- 改了用户能看见的行为（提示语、退出码、帮助），必须动 `tests/cli.rs`。
  加一条就够，但要真断言「屏幕上出现什么字」——这是用户唯一能感知的部分。
- 每个真 bug 都要留一个**回归测试**——名字说清是什么 bug，例如
  `wrong_path_says_not_found_not_empty`、`yulin_certificate_bib_is_not_split_row`。
- **测试红了不许改断言。** 失败只有两种原因：代码错了，或者测试的期望一开始就写错了。
  先分清是哪一种。为了让绿灯亮起来，把 `assert_eq!(got, 3)` 改成 `assert!(got > 0)`，
  等于把护栏拆了刷一层漆——它还是绿的，只是不再挡任何东西。
- **报测试总数只认 `just verify` 的 passed。** 别拿 `--list | wc -l` 数：
  ignored 的也会算进去（2026-11-30 把 227 报成 228 就是这么来的）。
  写进演示稿/文档的数字，要能和那一行 `test result: ok. N passed` 对上。
- 别写敷衍测试。`assert!(result.is_ok())` 这种不检查具体值的断言，
  和没写测试的区别只是覆盖率好看。要断言**用户能感知到的那部分**：具体数字、
  具体哪一句话、具体哪个文件。
- 修真问题时先加测试复现，再改代码。用真证书图片的行序，不要自造「看起来差不多」的输入。
- **没验上就说没验上，不许报喜。** 接口返回成功、目录里查得到名字，都不等于文件真的在表上——
  实测见过 MTP 说成功、读回 0 字节、拔线重插文件根本不存在。收尾那句话必须照着
  「读回哈希对上几件」说，不能写死成「都送进去了」。报喜比报错更坏：
  报错人会再试一次，报喜人就以为办完了。
  **真图和自造图的差异已经坑过两次**（西马、榆林）。
- 改完源码必须 `cargo build`——只跑 `cargo test` 不会更新 `target/debug/ferry`，
  验 CLI 行为时用的还是旧二进制。

## 全绿只是入场券：真入口要人亲手点（2026-11-30 对照文章）

读到一篇讲并行智能体 36 小时堆出 26 万行身份平台的文章，最值得抄的不是产量，
是它翻车的三处：单测全绿却没有登录页；审批页显示「没有变更」而底层其实有两条映射；
切掉旧登录通道后自己被锁在门外。Ferry 已经有对应的护栏，写成硬规矩免得下次靠运气：

- **回执、页面、账本三者要对齐，缺一不可。** 上传返回 202 不算成功，回 `run list`
  真找到那一场才算；页面写「没有变更」之前，先看服务端/底层实际写了什么。
  `slidep inspect` 逐页比文字和坐标，比 `git diff` 看 pptx 字节可靠。
- **断旧通道前先留逃生暗门。** pure 切默认仍留 `FERRY_MTP_BACKEND=libmtp`；
  非官方上传通道没被真账号验证之前，绝不劝人关掉网页手工导入。
- **危险动作不许用分号串。** `合并 && 清理` 才安全；`合并 ; 清理` 会在合并失败时
  照样删掉 worktree。删活动、覆盖 pptx、传测试文件都按「先预览 / 先写临时文件 /
  用完必删」来；`just deck` 中途失败必须保留旧 pptx。
- **测试全绿之后，亲手点一遍真入口。** 假服务器验边界，真表验 PID 和读回哈希，
  真账号验 6 场是否都在。绿勾是入场券，不是验收单。

## 变异测试：覆盖率只说明「代码被执行过」

覆盖率 65% 不等于测试有用。`just mutants` 会故意把源码改坏——`+` 改 `-`、删掉 `!`、
`||` 改 `&&`、`depth + 1` 改 `depth * 1`——然后看测试能不能抓住。抓不住的那个变异体，
说明对应那段逻辑**没有任何测试在验证它的行为**。

- 日常提交不用跑（慢，全库十几分钟）。新增或大改纯逻辑模块后跑一次：
  `just FILE=src/route.rs mutants`
- 漏网的变异体只有两种处理方式：**补一条会失败的测试**，或者
  **承认这段代码是多余的、把它删掉**。不许「看一眼觉得没事」就放过。
  2026-11-29 第一次跑：`route.rs` 84 个变异体漏网 16 个，补测时顺手抓出一个真 bug——
  第 4 层目录里的文件被静默跳过（深度检查多算了一层）。
- **等价变异是第三种，要写下来而不是每次重看一遍**（2026-11-30）。有些变异
  改了程序行为真的不变：`0x40 | local` 改成 `^`（local 只有 0..15，没有重叠位）、
  `wanted_field` 恒 true（多存几个永远查不到的字段）。这类你写不出会红的测试——
  不是测试不够，是它真等价。写进 `.cargo/mutants.toml` 的 `exclude_re`，每条
  注明「为什么等价」+「什么情况下这条不成立」（前提变了要删掉重判）。
  不记的话，每次跑完看到几十行眼熟的漏网，慢慢就整段跳过了，
  真漏洞混在里面也没人看——那才是变异测试真正失效的样子。
- **说「快了」要能复现**（2026-11-30）。`just bench-fit` 拿 5 万点 FIT 反复解码，
  输出中位和最快耗时。改解码逻辑前后各跑一次，别凭感觉报百分比。
  注意噪声：同一份代码连跑两次能差 8%（5 万点在 5.5 / 6.0 ms 之间跳）。
  差得比这更小的改动，就说「代码更简单了」，不要编一个提速数字出来。
- 变异测试比覆盖率更能防自欺：覆盖率靠「这行被执行过」，变异测试要的是
  「这段逻辑改坏了，有测试会叫」。
- **跑变异测试的时候不要改源码**（2026-12-01 踩到）：`cargo mutants` 是在原地
  改文件、跑测试、再改回来的。一边跑一边编辑，轻则那一轮的结论对应的是「中间
  那个版本的代码」，重则改动被它覆盖回去。要改就先把那一轮杀掉。
  同理别在同一个 `target/` 上并行跑 `just verify`：构建锁会互相等，甚至把跑动中
  的那一轮打断（2026-11-30 遇到过一次 `status: interrupted`）。
- **encode→parse 的 roundtrip 守不住换算常量**（2026-11-30 实测）：把 FIT 的
  `/100` 改成 `*100`、semicircles 的 `180/2^31` 改坏、crc16 的 `^=` 改 `|=`，
  自产自销的 roundtrip 测试照样绿——编码解码共用同一常量，一起错就测不出来。
  `cargo mutants` 对 `fit.rs` 一扫：193 个变异体漏网 70 个，全是这类。
  修法：① 字节级独立样本——手工按 FIT 协议写死字段字节，直接断言解出的
  具体数值（lat/lon/distance/speed/altitude），不经 encode；② 纯函数写死
  标准向量——crc16 用官方 `123456789→0xBB3D`，read_num 逐类型测 MAX 哨兵。
  补完漏网 70→44。当时以为剩下的「只有真表能验」，是想岔了：真表验的是
  「佳明读得懂」，字节断言验的是「我们写的值对不对」，两件事不冲突。
  2026-11-30 又给 encode 补了第二把尺子——`tests.rs` 里的 `data_messages()`
  只解结构（头 + 定义消息 + 字段字节）、不做任何换算，于是可以直接断言
  `123.45 m → 12345`、`90° → 2^30`、缺数据 → 各类型 MAX 哨兵。
  补完 195 个变异体只剩 2 个漏网：1 个补了测试（session 的
  `total_elapsed_time` 和 `total_timer_time` 是两列，只断言了前一个），
  1 个判定等价写进了 `.cargo/mutants.toml`。
- **缺数据要写 invalid，不能写 0**（2026-11-30）。没有 GPS 的跑步机记录、
  只有时间没有心率的轨迹点，`lat/lon/distance/speed/altitude` 必须写成
  FIT 各类型的 MAX 哨兵。写 0 的后果不是「显示空白」：海拔 0 会被佳明读成
  **-500 m**，速度 0 会被读成「站着不动」，坐标全挤到几内亚湾。
  这类测试要断言**字节**，不能只断言「能 roundtrip」——encode 写 0、
  decode 也读 0，roundtrip 一点事没有。
  **凡是"自己造数据自己读"的测试，都要问一句：常量改错了它会红吗？**

## 核对的两条通道（2026-11-29）

`ferry run check` 要回答「那几场到底进 Connect 了没有」，通道有两条：

- **官方 Personal API**（`ferry run key <密钥>`）——优先，最稳。
- **网页登录态**（`ferry run login` 的那份令牌）——和写入同一个令牌，刚传完就能核对。

规矩：

- 判重只有 `personal::reconcile` 一处；翻页和解析只有 `personal::fetch_activities` 一份。
  不要给第二条通道另写一套——两套算法早晚对不上，而且对不上时没人看得出来。
- 「用哪条通道读」也只有 `cmd::util::read_activities` 一处：`check` 和 `list` 都走它。
  新加一个要读账号的命令，别自己再写一遍 if/else，否则哪天一个命令说「官方接口」、
  另一个说「登录态」，用户不知道该信哪个。
- `ferry run list` 只回答两件事：这条是 ferry 导的（走哪条路），或者账本里没有。
  别拿 `isManualActivity` 或名字去推「这是谁录的」——见下一节。
- 「被拒」和「网络坏了」必须分开（`ReadError::Rejected` vs `Other`），
  因为给的下一句建议完全不同：一个是重登、一个是稍后再试。
- 登录过的人不该被「先去网页生成密钥」拦住。2026-11-29 实测撞到过：
  刚用 `--upload` 写进两场，想核对却卡在密钥上。

## 官方 API 文档核对（2026-11-30）

查过官方文档，别再凭印象猜：

- [Personal API](https://developer.garmin.com/gc-developer-program/personal)：
  个人密钥换 token，**pull only**；[FAQ](https://developer.garmin.com/gc-developer-program/personal/personal-faq)
  写明密钥可选 30/90/180 天或一年到期，access token 24 小时有效、不支持 refresh
  （到期拿同一密钥重换），服务器有 `personal.connectapi.garmin.com` 和
  `personal.connectapi.garmin.cn`。
- [开发者计划](https://developer.garmin.com/gc-developer-program/overview/)的
  Business / Starter / Enterprise 要申请，Delivery 是 push——方向是 Garmin 推给你，
  不是你往 Garmin 写。
- **结论**：`check` / `list` 用官方只读；`upload` / `rm` 只能走非官方通道。
  不要去 Personal API 里找 POST/PUT/DELETE 写活动——没有。`personal.rs` 已经按
  「无 refresh、token 24h」实现，别再加一套刷新逻辑。
- 官方还开源了 [`connect-personal-api-python`](https://github.com/garmin/connect-personal-api-python)
  （2026-11-30 对照过），两条已对齐的实现细节别改回去：
  - 令牌缓存和密钥一样按 **0600** 落盘——里面是明文 bearer token，
    漏掉 restrict 就等于把凭据摊在磁盘上（`write_cache` 里有测试守着）。
  - 缓存复用留 **1 小时**余量，不是 5 分钟（`TOKEN_REUSE_MARGIN_SECS`）：
    官方只复用「距过期超过一小时」的令牌，避免翻页/下载途中过期。
  - 401 不重试；清掉缓存让下次重换即可。官方也没有 refresh token。

## 别拿 `isManualActivity` 判断数据来源（2026-11-30 踩过）

用户问「9 月 1 日那条哪来的」，我看了佳明的 `isManualActivity: true` 就说
「你自己手动录的」。错了：**ferry 自己传上去的马拉松这个字段也是 true**。
佳明把「用户手动添加」和「第三方写入」都标成 manual，这个 flag 没有区分力。

真正的证据是两样：`metadataDTO.uploadedDate`（什么时候写进来的）和**内容指纹**
（起终点坐标、时长、距离能不能对上本地某个文件）。9 月 1 日那条就是
`/tmp/ferrymix/run.gpx`：坐标 34.20,108.90→34.202,108.902、601 秒、288.6 米，
而上传时间是 11-29 23:54（我们做验证那会儿），不是 9 月 1 日。

删活动统一走 `ferry run rm <编号>`：先读详情列出来，加 `--yes` 才删，
删前把原始 JSON 备份到 `~/.ferry/deleted/<编号>.json`，备份写不下来就不删。

## OCR 只修「结构上能还原」的错，不修「认错数字」的错（2026-11-30）

四张真证书，三种失败，处理方式必须分开：

| OCR 给的东西 | 判定 | 做法 |
|---|---|---|
| 日期那行压根没出现 | 红章压住红字，信息不在图上 | 报错 + 让人 `--date`，不要瞎猜 |
| `（20269月19日` | 「年」被吞、左边多一个括号，但数字是对的 | `find_date` 拆开还原：四位年份 + 1~2 位月份 |
| `4026年6月23日` | 年份和日子都认错了 | **不修**。按 4026 丢掉这行，宁可报「没认出日期」 |

判据是「拆开之后能不能被日历验证」：`date_from` 限年份 1990..=2100、月日
必须在日历里站得住，`21097-5`、`202613月40日` 这种直接被挡回去（有测试）。

「认出个大概」是最坏的结果——用户不会去核，错日期就悄悄进了账号。

## 判据函数的测试：一条样本只触发一个条件（2026-12-01）

`cert/fields.rs` 全是「一行字 → 一个字段」的布尔判据。跑变异测试：227 个变异体
漏网 69 个，绝大多数是关键词列表里的 `||` 被改成 `&&`。补完 **69 → 0**：
排除掉 15 条「等价 / 真实输入触发不到」之后，211 个可测变异体全部抓住。

不是没写测试，是**样本太"全"**：`"平均时速 11.24km/h"` 同时含「时速」和
「km/h」，把其中一个关键词的匹配改坏，另一个把它救回来，测试照样绿。
`pick_race` 的排除条件更明显：`"男子全程马拉松 42.195公里"` 一行踩中
「男子」「全程」「公里」三条规则，改坏一条还有两条兜着。

规矩：**测布尔判据时，一条样本只能触发一个条件。**

- `is_speed_or_pace`：`"11.24km/h"` / `"00:05:21/km"` / `"配速 5'30\""` 各一条，
  不要写成 `"平均时速 11.24km/h"`。
- `pick_race`：`"男子马拉松"` / `"全程马拉松"` / `"马拉松 42.195公里"` 各一条。

这条不只对成绩单成立：凡是「一列关键词用 `||` 连起来」的判据，都要问一句
**「我这条样本是不是同时命中了两个」**——命中了就测不出任何一个坏掉。

同一轮修掉两个真 bug：

- `looks_garbled` 的注释说认「田110合」这种「汉字-数字-汉字」，代码却只看紧邻
  的三个字符；`田110合` 中间有两个数字，**注释自己举的例子都判不出来**。
  改成「数字两边最近的非数字字符都是汉字」，中间夹一串数字也认。
- `pick_race` 会把公章「××马拉松赛组委会」当成赛事名写进 Connect。现在负分的
  候选（公章 -30、乱码 -20）直接丢弃，没有正名时兜底成「马拉松」——
  **名字错了比没认出来更难发现**，这是 `extract` 里自己写过的话。

## 宽松的判据会吃掉邻居的字段（2026-12-01 手工录入）

`activity/manual.rs` 的日期判据原来是「一个块里有两个数字就当日期，按 月.日 认」。
看着宽松，实际把三种常见输入都吃了：

| 输入 | 被读成 | 用户看到 |
|---|---|---|
| `06:30,2025-03-16,...` | 6 月 30 日 | 日期错成另一天，整行「成功」 |
| `5.5km` | 5 月 5 日 | 这块被消费掉，报「找不到距离」 |
| `10.5` | 10 月 5 日 | 同上 |

规矩：**判据宁可严，严了会报错；宽了会静默写错。** 具体做法：

- 日期必须有分隔符（`-`、`/`、`年月日`；`.` 只认带年份的三段）。
- **带单位的块永远不是日期**：`10.5km`、`52min`、`45分钟` 先被 `looks_like_quantity` 挡掉。
- `is_date_only` 用的是同一个判据，所以「时刻粘回日期」的逻辑也跟着变严——
  以前它会把 `5.5` 当日期，把后面的 `32:00` 粘到一块，两个字段一起丢。

顺带修掉两处同源问题：

- **`1h52m` 丢分钟**：`m` 被当成单位名（米）跳过，`1 小时 52 分` 只剩 1 小时。
  现在「前面出现过小时」的 `m` 才算分钟，单独一个 `52m` 仍是 52 米。
  被空格拆开的 `1h 52m 30s` 在 `split_chunks` 里拼回去——不拼会变成
  「1 小时跑了 52 米」。
- **配速值不能当时长**：只有配速列、没有时长列的表，曾被读成「10 公里跑了
  5 分 30 秒」。现在「配速」标签后面那个数直接跳过，宁可报「找不到时长」。

教训：**改解析器之前先把真实输入跑一遍**（写个 `examples/probe.rs` 打出来看），
不要只看单测绿。上面三条单测全绿时都活着——测试里的距离恰好写成 `10.00`
（`.00` 让 `is_date_only` 返回 false），把 bug 挡住了。

### 两段冒号：「1:52」到底读哪个（`resolve_two_part_clock`）

`1:52` 可以是 1 小时 52 分，也可以是 1 分 52 秒。原来的判据是「按分:秒算出来
的配速快于 2:30/km 就改读成时:分，但改完慢于 15:00/km 就又不改」。三段闸，
只有第一段有测试。抽成函数后只剩一条判据：**哪个读法的配速落在人类区间
（2:30 ~ 15:00 每公里）里就用哪个，都不在就原样返回**。

关键简化：两种读法**正好差 60 倍**——`a*3600 + b*60 == 60*(a*60 + b)`。
所以不用把 a、b 拆出来重拼（那一版里的 `/ 60` 改成 `% 60` 都测不出来），
乘 60 就行。两个区间相差 60 倍，不可能同时成立，所以只试 60 倍那个就够。

顺带修掉一个真错：`10公里 2:30` 原来按「2 分 30 秒」写进账号（那是 40 km/h），
现在读成 2 小时 30 分——15:00/km 是走路，属于人类，上界必须是闭区间。

**溢出**：`parse_duration` 原来用 `v[0] * 60` 这种 u32 乘法，`4294967295:00`
这种输入在 debug 构建里直接 panic（和 FIT 的 `read_num` 越界同一类），release
里绕回一个离谱的小数字。现在走 `hms_secs()`：i64 累加 + `checked_*` +
`u32::try_from`，溢出就当「不是时长」。

**两条冗余判据直接删掉，别补测试**（补了也是在守住死代码）：
`dur_strong.is_none() && dur_weak.is_some()` 的后半句，被上面的 `ok_or` 保证；
`parts.iter().all(|p| !p.is_empty() && ..)` 的前半句，被下面的长度比对保证
（空串 parse 失败会被丢掉，长度就对不上）。

## 上传接口的三条实测结论（2026-11-30 真账号验证）

`ferry run connect` 直到这天之前**从没在真账号上跑通过**——单测和假服务器全绿，
真号上传 100% 失败。三个坑，一个比一个隐蔽：

1. **TCX 的 `<Author>` 必须是 `xsi:type="Application_t"`。** 写成 `Device_t`
   （Device_t 是「录这条活动的设备」，不是作者）时，佳明一律回
   `500 An unexpected error occurred while processing the file.`，
   不带任何字段级提示。加上 `Build` / `LangID` / `PartNumber` 就收了。
   A/B 实证：只改这一个元素，500 → 202。回归测试 `作者要写成application_t不然佳明拒收`。
2. **路径。** `connectapi.<域>/upload-service/upload/.tcx` 和 `/upload-service/upload`
   都收；老的 `connect.<域>/upload-service/upload` 现在回 404。按这个顺序试。
3. **202 只代表「收下了」。** 这时 `successes` 和 `failures` 都是空数组，
   后台还在处理。以前 `classify` 把这种当成「没看懂佳明的回复」，等于把成功报成失败；
   现在单独算 `Accepted`，然后**回活动列表核对**：本地那场（开始时刻容差 2 分钟 +
   距离容差 2% + 时长容差 2 分钟）在列表里查到了才算到了，账本也只记查到的。
   没查到的不记账本，下次还会重传——重复上传佳明会回 409 `Duplicate Activity.`，
   自然收敛，不会堆出两三条。

核对走 `Client::confirm()`，读的就是 `run check` 那条登录态通道（`FERRY_CONNECT_BASE`
可替换基址），所以假服务器能测到「查到了哪一条、编号多少」。

**删测试记录也别手软**：验证完用 `ferry run rm <编号> --yes` 删干净，顺手看看
`~/.ferry/runs.jsonl` 有没有留下测试条目。注意活动的**搜索接口有延迟**——
刚删完还能在列表里看到，按编号取详情是 404 才算真没了。

**别拿真账号做 A/B 探测（2026-11-30 当天被打脸两次）。** 排查 `Author` 类型时，
我用 curl 往真账号连发了 5、6 份只改了一个元素的 TCX，凭「报错文案」判断哪份被拒。
实际上佳明对**收下的**文件回 202，`successes` 为空——当时读成「失败」，于是
账号里静悄悄多出两条 `西安市 跑步 · 1.5237 km · 06:00`（667625975 / 667626117），
用户下午在 App 里看到，问「我明明没跑这个」。

规矩：往真账号写数据的探测，做之前先说清「预期会多出几条、什么时间、什么距离」，
做完**立刻按时间窗口回列表核对新增**（不能只看接口返回），确认多出来的就是预期的
那几条，能删的当场删掉。要 A/B 就别往真账号 A/B——先在假服务器上排除
「结构写错」这一层，真账号只发一次最终版。

## 登录态会自己续（2026-11-29 实测）

佳明给的 access token 只有 18 小时左右。`Client::load` 在快过期时会用
refresh token 换一个新的，所以「登录一次，以后不用再登」是真话——**前提是
续期后把新令牌写回 `connect.json`**。

- **佳明的 refresh_token 是轮换的**：续一次，旧的立刻作废。实证方式：把
  `expires_at` 改成 `1` 跑一次 `run check`，再对比文件——`access_token` 和
  `refresh_token` 都变了，`display_name`/`region` 不变。
- 所以续期结果必须 `persist()` 落盘，不能只留在内存里。只换不存，下一次续期
  必失败，用户就得重新登录，而且失败现场看起来像「佳明把我踢了」。
- `expires_at == 0` 表示佳明没给期限，这时候**不续**（`needs_refresh` 的
  `> 0` 就是干这个的）：硬续可能把本来能用的令牌换坏。

## 构建环境（macOS）

默认 `just build` / `just test` / `just install` 零系统依赖，不需要下面任何东西。
只有开 `libmtp` feature（`just verify` 的退路那条、`just probe`、`just install-libmtp`）
才需要 libmtp 这个 C 库。这三个环境变量 justfile 已收好，不用手敲：
```
LIBCLANG_PATH=/Library/Developer/CommandLineTools/usr/lib
BINDGEN_EXTRA_CLANG_ARGS="-I/opt/homebrew/include -F/opt/homebrew/Frameworks"
PATH="$(pwd)/scripts:$PATH"      # scripts/pkg-config 是给 libmtp 写的替身
```
OCR 用 `swiftc -O` 编译后缓存在 `~/.ferry/cache/`，不要直接 `swift ocr.swift`（会被 SIGKILL）。

## FIT 只读：对齐官方 SDK，但不越界（2026-11-30）

对照佳明官方 [`fit-python-sdk`](https://github.com/garmin/fit-python-sdk) 核对过：

- `fit/decode.rs` 的 `parse_bytes` **必须校验头 CRC 和文件 CRC**：官方 `read()` 默认
  `enable_crc_check=True`，`check_integrity` 查头 CRC（前 12 字节）+ 整段
  （头 + data）CRC，并要求头 + 数据 + 2 字节 CRC 都在。之前 Ferry 只查 `.FIT`
  magic、用 `min` 截断就往下读，损坏文件会被静默读成活动。两条回归测试
  `corrupted_file_crc_is_rejected` / `truncated_fit_file_is_rejected` 守着。
- **不要照着别的库"补"压缩时间戳**。官方 Python SDK 的
  `__decode_compressed_timestamp_message` 直接 `raise_error("Unexpected ...")`，
  它自己就不支持。没有真实 FIT 样本、没有官方实现依据时，凭文档猜协议就是
  制造假数据，和「用真证书行序、不用自造图」是同一条纪律。要支持得先拿到真表
  导出的 `.fit` 样本。
- 不把通用 FIT SDK 塞进 Ferry：`rustyfit` / `fit-sdk-rust` 在 crates.io 上做得
  很好，但 Ferry 只写「活动文件」这一小块，599 行窄实现已在真表验过。
  通用库是另一个项目，不是 Ferry 的依赖。

### 解析循环：偏移在定义时算好，别逐条哈希（2026-11-30）

FIT 的定义消息本来就把「字段顺序 + 每段多长」写在文件里。以前每条数据消息都
重建一个 `HashMap<u8, f64>`、还把定义 `Vec` `clone()` 一遍——两万点的活动就是
四万次堆分配。改成读到定义时算好每个字段在消息内的偏移（`MessageDef`），数据
消息只切一次 slice 再按偏移取值：**20 000 点从 8.32 ms 降到 2.41 ms**。
以后加要读的字段：在 `wanted_field` 和下面 `match def.global` 两处同时加，
只加一处就会永远读出 `None`。

定义表本身用 `[Option<MessageDef>; 16]` 而不是 `HashMap`：local 只有 4 bit，
就是 16 个槽位，没必要为它算哈希。**这不是性能优化**——`just bench-fit` 实测
两者差在噪声内（5 万点 5.5~6.0 ms 来回跳），理由是「只有 16 个槽位就不该用
需要哈希的东西」，顺手少一个分配。

改了这块就前后各跑一次 `just bench-fit`（5 万点、取中位）。**注意噪声：
同一份代码连跑两次能差 8%**，差得比这小的改动就说「代码更简单了」，
别编一个提速百分比出来。

### 坏文件只许报错，不许 panic（2026-11-30 测出来的真 bug）

`parse_bytes` 是「从手表拷出来的文件」的入口，文件可能是坏的。规矩：

- **不信定义里写的 `size` / `base` 组合**。`read_num` 以前直接 `bytes[1]`、
  `bytes[3]` 取数，一个「base 说 uint32、size 只给 1 字节」的坏文件就让整个
  CLI `index out of bounds` 崩掉。现在统一走 `take::<N>()`，取不到按无效值处理。
- **测试办法是随机损坏**：拿一个合法 FIT，随机翻转 body 字节，**重算 CRC**
  （否则全被 CRC 提前挡住，测不到解析逻辑），跑三千组，只要不 panic 就算过。
  这比手写两三个畸形样本靠谱——真 bug 就是它翻出来的。
- **不认识的记录宁可报错，不要「跳过去继续读」**。压缩时间戳记录以前只跳
  1 个字节，后面的字段数据被当成消息头继续解析：表面成功、轨迹全错。
  现在直接返回「不支持压缩时间戳」并让用户改用 TCX。少读一条能接受，
  读错一条写进表里不能接受。
- **文件头 12 / 14 字节都要有样本**。FIT 规范两种都允许（12 字节版没有头 CRC），
  不少设备就写 12。样本清一色 14 时，`header_size == 14` 那条分支等于没测。
- **「只有 record」和「只有 session」都得能读**。中途断电的 FIT 没有 session；
  有些导出只有概要没有逐点。前者不能被判成「没有可用数据」，后者也不能因为
  「点数为 0」被丢掉。`parse_path`（真正读盘那条路）也要有测试——它被整个换成
  `Ok(vec![])` 时，只有直接调它的测试会叫。

## 边界（不做）

- 不伪造 FIT 文件冒充真实跑步——会污染 PR 和训练负荷。成绩单走「手动添加活动」。
- 不上云、不建账号、不碰未开放接口、不做订阅。
- **不做网页，不做小程序，不做 App**（2026-11-29 定）。传歌要 USB、写账号要密码，
  这两件事在浏览器和小程序里要么做不到、要么不该做；一旦有服务端，文件就得先上传，
  和「东西全留在本机」直接冲突。要降门槛就降操作门槛（双击 → 拖 → 回车），
  不要换形态。理由写在 `docs/positioning.md`。
- 佳明官方没有写活动的接口；写账号必须用户登录态，这一环按设计只能本人操作。

- **改完源码测试没反应，先 `touch` 一下。** `cp` 把备份写回原文件时，
  mtime 可能落在同一秒，cargo 认为不用重编译，测试跑的还是旧二进制——
  你会看到「代码改坏了测试还全绿」，然后误判成「有测试保护」。
  2026-11-30 实测：`cp` 恢复备份后有 2 条测试其实是红的，`touch` 才跑出来。
  同一个坑会让 `cargo mutants` 的 MISSED 数字失去意义（构建 0-1 秒的，
  基本就是没重编译）。

## 不抽 Personal API 客户端库（2026-11-30 查过）

两次动过「把 `personal.rs` 抽成独立 crate」的念头，查完都否了，别再提第三次：

- **crates.io 上已有 `garmin-rs`**（cameronpickham/garmin-rs，0.1.0，一个多月前
  发布）：async client for Garmin Connect Personal API，27 个 endpoint（活动 /
  睡眠 / HRV / 体重 / Body Battery…），MIT OR Apache-2.0。从头做是重复劳动。
- **也别把 Ferry 换成 `garmin-rs`**：它是 async + tokio（Ferry CLI 刻意同步、
  不引 tokio）；只有 12 次下载、0.1.0，没人验过；`DEFAULT_BASE_URL` 写死
  `.com`，中国区 `.cn` 得手动 `base_url()`，而 Ferry 已经踩过这个坑。
- Ferry 的 `personal.rs` 744 行只做活动搜索 + 核对，真账号跑通、0600 缓存、
  1 小时余量都有测试守着，继续自己用。要睡眠 / HRV 那些 endpoint 是另一个
  项目的事，不是 Ferry 的依赖。
- 和 FIT SDK 那次是同一个教训：**先 `cargo search` 再决定要不要造轮子**。
