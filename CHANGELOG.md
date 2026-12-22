# 更新日志

从 v0.2.0 开始记版本。更早的提交看 `git log`。

## [0.3.5] - 2026-12-22

一句话：把 Spec/Design/Tasks 三件套和安装包自检落地；非法训练计划 JSON 会直接说清原因。

### 改了什么

- **Spec / Design / Tasks 三件套**：`docs/spec.md` 按高质量 Spec 模板重写（FR/AC 编号、接口成功/异常/边界示例、任务与风险表）；新增 `docs/design.md`（技术设计）与 `docs/tasks.md`（任务台账），Spec 只留任务摘要避免两份漂移。
- **安装包自检**：`just pkg` 构建后自动展开 pkg，校验 `/usr/local/bin/ferry` 可执行、`/Applications/Ferry.command` 可执行、包内版本与 `Cargo.toml` 一致。
- **非法计划 JSON 提示**：`ferry bad.json` 不再只说「不认识」，而是说明具体原因（格式不对/校验不过/超过 1MB）并给出 `ferry workout --example` 模板命令；计划 JSON 最少字段说明修正为 `name` + `steps`（`sport` 可省略，默认 `running`）。
- 装：Release 提供 `ferry-0.3.5-arm64.pkg` / `ferry-0.3.5-arm64.tar.gz`。

## [0.3.4] - 2026-12-22

一句话：定位收口为「把东西送进佳明，把数据算回本地」；主入口直接认训练计划 JSON，安装包补上桌面双击入口。

### 改了什么

- 产品定位收口为双向：**「把东西送进佳明，把数据算回本地」**。同步 README、定位文档、CLI 帮助与向导首屏、安装包欢迎页、Cargo 元数据、GitHub 仓库描述与话题标签；训练课表（`ferry workout`）和跑后数据（`ferry run brief / metrics`）现在也出现在顶层用法里。定位与验收写进 `docs/spec.md`。
- **主入口认训练计划 JSON**：直接给 `ferry plan.json`（或一个装着计划文件的文件夹）也会自动识别并写进手表（只认解析 + 校验都过的计划 JSON，普通 JSON 不会被误判；超过 1MB 的大 JSON 不读）；`ferry workout` 保留给 `--dry-run` / `--out` / Intervals 导出等细控场景。顺带修掉不带 `--out` 时临时 `.fit` 留在系统临时目录的问题。
- **双击入口进安装包**：`.pkg` 除了安装 `/usr/local/bin/ferry`，还会在「应用程序」放一个 `Ferry.command`；用户不装 Rust、不跑 `just shortcut`，也能双击 → 拖文件 → 回车。
- 测试与质量：默认配置 677 条测试全过（行覆盖率 89.5%、函数 90.7%）；`route.rs` / `workout/mod.rs` / `cmd/workout.rs` / `cmd/ship.rs` / `main.rs` 变异漏网清零；`just verify` 双配置 + proof-honesty 全绿。
- 历史产物 `docs/story/ferry-story.html` 保留 v0.2.0 原文，顶部加注当前定位；`docs/deck/Ferry-项目介绍` 已同步到新定位与 v0.3.4（新增第 14 页讲训练闭环与本地指标，原结尾页顺延为 15），`just deck` 重建并 `just deck-check` 通过。
- 装：Release 提供 `ferry-0.3.4-arm64.pkg` / `ferry-0.3.4-arm64.tar.gz`。

## 怎么装（只看这一段就够）

下载本页下面标着 **「双击安装（推荐）」** 的 `ferry-*.pkg`，双击 → 输一次开机密码 → 完成。
它把 `ferry` 放进 `/usr/local/bin`，装完不用改任何配置。

> **第一次打开 macOS 会拦一下。** 包没做 Apple 签名（那要 99 美元/年），
> 系统会说「无法验证开发者」。按提示去「系统设置 → 隐私与安全性」点一次
> 「仍要打开」，再双击一次就好。**只问这一次。**

装完打开终端敲 `ferry --version`，看到 `ferry 0.3.5` 就成了。

下面另一个文件 `ferry-*.tar.gz` 是给会用终端的人：解压后把 `ferry` 放进
`~/.cargo/bin`。两个文件里的程序一模一样，**选一个就行，不用都下**。

## [0.3.3] - 2026-12-21

一句话：给证明和发布再加两道 fail-closed 门禁（借鉴 factseal）。

### 改了什么

- **expected_kani.json**：源码里每个 `#[kani::proof]` harness 必须在期望表登记且必须有 `PASS`
  记录；缺记录 = UNVERIFIED（不通过）；expected / 源码 / 结果 / 台账必须四方一致。
- **proof-receipt.json**：绑定 `attach.rs`、Kani 源码、promises/ledger/expected/gaps、
  Lean 规格 / 公理记录 / 对账表的 sha256；任一文件改了而未重签，门禁判 stale
  （`just proof-status` 重签）。`proof-honesty` 负向样本从 10 增至 14 个。
- **just release-preflight**：发布前 fail-closed 检查——已跟踪文件干净、`Cargo.lock`
  版本一致、`CHANGELOG` 有条目、标签不可重放，并跑 proof-honesty + verify + formal-check；
  全过才打印下一步发布命令。
- 装：Release 提供 `ferry-0.3.3-arm64.pkg` / `ferry-0.3.3-arm64.tar.gz`。

## [0.3.2] - 2026-12-21

一句话：连不上时先告诉你是哪个程序占着 USB。

### 改了什么

- 打开失败或找不到手表时，检查 `ps` 里常见占用 USB/MTP 的进程（Garmin Express、
  Garmin Express Service、Garmin Express Helper、GarminDeviceService、Android File Transfer、
  Android File Transfer Agent、OpenMTP、AndroidFileTransfer），在报错后列出并提示先关掉再插；
  纯 Rust 与 libmtp 退路两边都生效。
- 进程名匹配属于经验规则（台账 C8，HEURISTIC），有单元测试
  `发现占用usb的冲突程序并给建议`；说明写入 `docs/connection.md`。
- 装：Release 提供 `ferry-0.3.2-arm64.pkg` / `ferry-0.3.2-arm64.tar.gz`；
  `just verify` 全绿（默认 + libmtp + proof-honesty）。

## [0.3.1] - 2026-12-21

一句话：修掉「插上表却连不上」的根因，连接判定补上形式化验证，Workouts 真机写入验证通过。

### 修了什么

- **连接判定**：对照 libmtp 真机日志和 GarminSync 确认 `091e:50a1` 才是 Forerunner 265 的
  MTP 模式，`091e:0003` 是 Garmin USB 模式（非 MTP）；`mtp-rs` 的端点布局兜底会把 `0003`
  误判成 MTP，导致 `OpenSession` 卡 30 秒超时。现在 `device/attach.rs` 纯状态机跳过 `0003`
  并最多等 5 秒让手表切到 `50a1`，等不到明确报错；单次传输超时缩到 8 秒，只对瞬时
  `Disconnected` 重试一次。绝不打开 `0003`，也不会把歌传进同时插着的手机。
- **运动计划真机验证**：在 Forerunner 265 上写入 225 字节 FIT workout，读回哈希一致；
  拔线重启后在「训练 → 训练计划」看到计划名；测试计划已从手表清理（记录见
  `docs/hardware-test.md`）。
- **形式化验证**：Kani 5 条有界证明 + Lean 3 条全称定理（仅依赖 `propext`）+ 228 组
  Lean↔Rust 对账 + `proof-honesty` 四方门禁（承诺↔证据↔源码↔文档台账，含 10 个必须能红的
  负向样本）。`just formal-check` 一键复核；说明与诚实边界见 `docs/connection.md`、
  `proofs/gaps.json`。

### 装

Release 提供 `ferry-0.3.1-arm64.pkg`（双击安装到 `/usr/local/bin`）和
`ferry-0.3.1-arm64.tar.gz`（解压放进 `~/.cargo/bin`），也可源码安装。
装完 `ferry --version` 应显示 `ferry 0.3.1`。

### 质量

- `just verify` 全绿（默认 + libmtp 退路两条配置 + proof-honesty 门禁）。
- 新增 `src/device/attach.rs` 变异测试：23 个变异体 / 22 caught / 1 unviable / 0 missed。
- 真表只读探测通过：Forerunner 265、剩余 4.61 GB、Music 102 / Podcasts 2。

## [0.3.0] - 2026-12-20

一句话：训练计划能编成课表、跑后数据能在本地算成指标和摘要。

### 能做

- **训练计划（Workouts）**：`ferry workout --example` 拿模板；`--dry-run` 只校验；
  `--out plan.fit` 离线生成 FIT；`ferry workout plan.json` 写入手表 `Workouts`（真机写入验证在 0.3.1 完成）。
- **课表区间导出**：`ferry workout plan.json --format intervals` 输出可读的分段表。
- **跑后指标**：`ferry run metrics <文件或目录> --as-of YYYY-MM-DD`，本地算 CTL / ATL / ACWR / VDOT，
  支持 GPX / TCX / FIT，`--out` 可写 JSON。
- **单次运动摘要**：`ferry run brief <文件或目录>`，单行 JSON，默认不导轨迹采样，`--out` 可写文件。
- **播放清单**：`ferry run playlist` 生成佳明认得的 m3u8（`0:/MUSIC/` 绝对路径 + CRLF），
  上传前会把清单排到设备目录最后。
- **原型与形式化资产**：`gui-prototype/` 桌面拖放原型（独立 crate，说明见其 README）；
  `zkp-prototype/` 计算完整性原型（独立 crate，不能防作弊）；训练计划形式化证明位于外部 Lean 4 仓库
  （`FerryWorkout.lean`，15 条定理，本仓库只引用）。

### 装

沿用 0.2.0 的安装方式：Release 里提供 `ferry-0.3.0-arm64.pkg`（双击安装到
`/usr/local/bin`）和 `ferry-0.3.0-arm64.tar.gz`（解压放进 `~/.cargo/bin`），
也可以用源码安装。0.3.0 的安装包已补打。
装完 `ferry --version` 应显示 `ferry 0.3.0`。

### 质量

- `just verify` 全绿（默认 + libmtp 退路两条配置）。
- 六个模块完成变异测试收口：`activity/brief`、`coach/metrics`、`workout/plan`、
  `workout/encode`、`workout/intervals`、`playlist`；漏网要么补了测试，要么在
  `.cargo/mutants.toml` 写明等价原因与前提失效条件。
- `tests/cli.rs` 为训练计划、跑后指标、跑后摘要、播放清单补了端到端用例。

### 已知边界 / 待验证（0.3.1 已处理）

- **Workouts 实际写入 Forerunner 265 待真机验证**（0.3.1 已通过，见上）。
- Ferry 不内置 LLM、不存对话；`run metrics` / `run brief` 只读本地文件、不联网。
- `gui-prototype/`、`zkp-prototype/` 为独立 crate，不随主程序安装；ZKP 原型不能防作弊。

## [0.2.0] - 2026-12-01

第一个可以日常用的版本。三条航线都跑通，并在真表（Forerunner 265）和真账号上验过。

### 能做

- **传歌进手表**：mp3 / m4a / flac / wav / aac 等。自动去重、按内容指纹跳过重复、
  每个文件读回哈希校验。文件名走账本分配、永不复用，绕开佳明「同名文件静默丢弃」
  的幽灵条目 bug。
- **旧跑步记录**：gpx / tcx / fit / zip 批量导入。按开始时间和距离判重，保留数据更全
  的一份；整理成可直接拖进 Connect 的 TCX 包，或转 FIT 写进手表（重启后在「历史」里
  能看到）。
- **成绩单照片**：本机 OCR 认出日期、项目、成绩，图片不出本机。可写进 Connect，
  也能生成手抄清单兜底；`ferry run check` 用官方只读接口逐条核对。
- **设备层**：默认纯 Rust（mtp-rs + nusb），零系统依赖；`libmtp` 作为显式退路
  （`FERRY_MTP_BACKEND=libmtp`）。
- **一个入口**：`ferry <东西>` 自己认类型；裸跑进向导；`just shortcut` 在桌面放一个
  双击入口。

### 装

- **双击安装包**（2026-12-02 补）：`ferry-0.2.0-arm64.pkg`，双击 → 输密码 → 装到
  `/usr/local/bin`，不用开终端、不用改 `PATH`。安装脚本会清掉系统的隔离标记——
  不清的话，装完第一次运行会被 macOS 直接杀掉（实测退出码 137，没有任何提示）。
- 未签名（没有 Apple 开发者证书），首次打开需要去「隐私与安全性」手动允许一次。

### 质量

- 580 条测试（默认配置），`just verify` 跑默认 + `--features libmtp` 两条配置，均全绿。
- 行覆盖率 88.8%，函数覆盖率 91.3%。核心逻辑均在 93% 以上：账本 96.9%、传输计划 99.2%、
  路由 97.5%、扫描 98.6%、成绩单字段抽取与核对 93%+。
- 关键模块跑过变异测试；漏网要么补测试清零，要么逐条判定为等价并记在
  `.cargo/mutants.toml`（每条都写了「为什么等价」和「前提变了要删」）。

### 已知边界

- 只在 macOS + Forerunner 265 上完整验过；其它表型、其它系统没有实测数据。
- `libmtp` 退路还有 37 个「整个方法体替换」的变异体测不到——libmtp 没有虚拟设备，
  这些路径只能插真表验，已作为已知缺口记录在 AGENTS.md。
- 上传到 Connect 走的是非官方通道，佳明改版可能失效。失效时退回「生成清单、手工录入」，
  这条退路一直保留。

### 不做

- 不上云、不建账号、不托管用户文件。
- 不伪造设备记录（不重放轨迹生成假活动）。
- 不做网页、小程序、App。
