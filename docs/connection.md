# 连接判定与验证证据

入口体验的第一关是「插上就能用」。这一页记录 Ferry 怎么判断连上的是哪台设备、什么时候该等、什么时候该报错，以及这些承诺用什么证据守住。

## 事实依据（不是凭印象）

- `091e:50a1` 是 Garmin Forerunner 265 的 **MTP 模式**：interface 字符串是 `"MTP"`、`bDeviceClass=0`。
  依据：libmtp 仓库真机日志 [`mags/mtp-detect-garmin-forerunner-265.txt`](https://github.com/libmtp/libmtp/blob/master/logs/mtp-detect-garmin-forerunner-265.txt)
  与 `music-players.h`（`{ "Garmin", 0x091e, "Forerunner 265", 0x50a1, ... }`）。
- `091e:0003` 是 **Garmin USB 模式，不是 MTP**。依据：
  - `meehien/GarminSync` `mtp_usb.rs`：`GARMIN_MODE_PID: 0x0003`，注释明确 "Garmin USB mode (not MTP)"；
  - `rcprcp/BigHeart` README：`091e:0003 — Garmin mode, not MTP`；
  - Garmin 官方论坛关于 USB 模式区别的讨论。
- `mtp-rs` 为了兼容 Kindle/旧设备，会在 `vendor class + bulk/interrupt 端点布局` 时把设备列为 MTP 候选（`OpenedDescriptorScan`）。对 Garmin `0003` 这会误判：`OpenSession` 一直等到传输超时。
  所以 Ferry 的纯 Rust 后端**不能直接拿 `mtp-rs` 的列表就去打开**，必须先用独立的连接状态机判断。

## 判定规则（`src/device/attach.rs`）

纯函数 `plan_scan(devices, waiting, time_left)` 不碰 USB、不碰时钟：

1. 从设备列表里按优先级认 Garmin：厂商号 `0x091e` > 厂商名 `garmin` > 产品名含 `garmin`；同优先级取先出现的。
2. 认不出 Garmin 且只有一台 → 打开它；一台都没有 → 报没设备；多台都认不出 → 报歧义，绝不猜。
3. 被选中的 Garmin 如果是 **Garmin USB 模式**（product id `0x0003`，或 mtp-rs 只是按端点布局猜的）：
   - 等待预算内（`time_left=true`）→ `WaitGarminMode`，每 250ms 重枚举，最多等 5 秒；
   - 预算耗尽 → `GarminModeNotReady`，直接告诉用户检查手表 USB 模式或重新插拔；
   - **任何情况下都不会 `Open` 它**。
4. 就绪的 MTP Garmin（`091e:50a1` 且有可靠 MTP 证据）→ 打开它。
5. 打开会话只对立刻返回的 `Disconnected` 重试一次；`Timeout` / 无设备 / 被占用 / 权限拒绝都不重试（超时默认 8 秒，不空等 30 秒）。结果不确定时绝不自动重试写操作（借自 qintopia Agent OS 的「丢失回执不证明失败」纪律）。

## 连不上时先看冲突进程

打开失败会在报错后面附上检测到的占用进程：`ps -axo pid=,args=` 匹配
Garmin Express / Garmin Express Service / Garmin Express Helper / GarminDeviceService /
Android File Transfer / Android File Transfer Agent / OpenMTP / AndroidFileTransfer。
让用户先关掉它们再插一次，而不是只看到 `Timeout`。进程名匹配是经验规则，不构成形式化保证
（见 C7 / `proofs/gaps.json`）。

## 验证台账

三层验证网：

- **Kani 有界模型检查**（`proofs/connection_kani.rs` → `just kani`）：直接 `#[path]` 引入生产 `attach.rs`，对符号输入证不变量；
- **Lean 4 独立规格**（`formal/connection/ConnectionSpec.lean` + `Parity.lean` → `just lean-build` / `just parity-table`）：不引用 Rust，另写一份语义并证明全称定理；`formal/connection/parity_table.csv` 由 `lake exe parity` 生成，Rust 测试逐行重算 228 组组合比对；
- **Rust 穷举测试**（`src/device/attach.rs`）：穷举手表 + 手机 / 相机 / 未知设备的排列组合，并同时断言「不该发生的副作用」：不打开 `0003`、不误开手机、多台未知报错。

`just proof-honesty` / `just verify` 的门禁会核对「承诺 ↔ 证据 ↔ 源码」四方：

- 承诺里的每个证据 ID 必须在台账登记，台账里的每条证据必须被至少一条承诺引用（无孤儿、无漏登）；
- **expected_kani.json**：源码里每个 `#[kani::proof]` harness 都必须在期望表登记，且必须有 `PASS` 记录；缺记录 = UNVERIFIED（不通过）；`INTRACTABLE` 必须在 `gaps.json` 写明；
- **proof-receipt.json**：绑定 `attach.rs`、Kani 源码、promises/ledger/expected/gaps、Lean 规格/公理记录/对账表的 sha256；其中任一文件变了而没收据重签，门禁判 stale（`just proof-status` 重签）；
- 证据文件与符号必须真实存在；Kani 结果必须 `PASS` 且源码 sha256 与当前一致（源码变了旧收据自动作废）；
- Lean 文件不得出现 `sorry`/`admit`/`axiom`，`#print axioms` 记录只能含标准核心公理；
- Lean 对账表的数据行数必须与台账 `count` 一致；
- 本页下面的台账块必须与 TSV 重新生成的结果逐字一致（防止手改状态）。

<!-- connection-proofs:begin (generated from proofs/promises.tsv + proofs/ledger.tsv by just proof-honesty --write; do not edit by hand) -->
| ID | 层级 | 状态 | 承诺 | 证据 |
|---|---|---|---|---|
| C1 | kernel | PROVED | plan_scan 永不把 Garmin USB 模式（091e:0003 或仅端点猜测）作为 Open 返回 | K1, L1, T01, T04, T05, P01 |
| C2 | kernel | PROVED | 认出 Garmin 时只打开 Garmin（绝不打开手机/其他设备）；打开的设备一定不是 Garmin USB 模式（Kani ≤2 台符号域 + 穷举） | K1, T01, P01 |
| C3 | kernel | PROVED | 认不出 Garmin 且设备多于一台时必报 Ambiguous，绝不猜；单台设备则打开它 | K2, K5, T01, P01 |
| C4 | kernel | PROVED | Garmin USB 模式：等待预算内只 WaitGarminMode，耗尽明确报 GarminModeNotReady；等待中空列表预算内继续等、耗尽报 NoDevice | K3, K4, L2, L3, T01, T06, P01 |
| C5 | kernel | TESTED | 打开会话只对 Disconnected 重试一次；Timeout/NoDevice/ExclusiveAccess/权限拒绝不重试；单次传输超时 8 秒 | T02, T03 |
| C6 | hardware | TESTED | Forerunner 265 真机：workout 写入 225 字节读回一致、拔线重启手表可见、测试计划已清理（人工验证，非 CI 自动化） | M01 |
| C7 | boundary | HEURISTIC | 真实 Garmin 固件/macOS IOKit 枚举时序与 MTP 会话稳定性不在 Kani/Lean 证明范围，只由保守等待与真机验证兜底 | M01 |
| C8 | rule | HEURISTIC | 连不上时识别常见占用 USB 的进程并给出关闭建议（进程名匹配是经验规则，不构成形式化保证） | T07 |
- 账本合计：承诺 8 条（PROVED 4 / TESTED 2 / HEURISTIC 2）；证据 17 条（kani 5 / lean 3 / parity 1 / test 7 / manual 1）。
<!-- connection-proofs:end -->
