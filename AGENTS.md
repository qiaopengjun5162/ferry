# Ferry · 项目纪律（给接手的 AI / 人）

## 一句话

**把电脑上的东西送进佳明。** 塞不进这句话的功能，就是另一个产品，不要往这里加。

## 最高优先级：不早停

用户反复说「继续」时，不要重复解释「做不了」，也不要再抛一个要用户执行的脚本。
先把「还缺什么、谁来做、我交付什么」讲清楚，能自己做完的就做完。
声明完成前自问：真的做完了，还是只是第一版？有疑虑就再来一轮。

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

- **所有自动化走 Makefile**，不要新建散落的 shell 脚本。新检查/构建步骤加 target。
- 改了代码要真正让人用上：`make install` 会编 release 并装进 `~/.cargo/bin`。
  别只在 `target/debug/ferry` 里验证——用户不会 `cd` 到项目目录敲相对路径。
- 提交前跑 `make verify`（格式 + 编译 + `clippy -D warnings` + 全部测试）。这是硬门槛。
- 改动要**按影响范围验证**：只改文档就别跑全套构建；改了 Rust 代码或 Cargo.toml 才跑 `make verify`。
- 不要 `cargo clean`（构建产物有环境绑定的 libmtp 绑定，重建很慢）。
- 生产代码里不写 `unwrap()` / `expect()` / `panic!`；错误用 `?` 和 `.context(...)` 带原因往上传。
  这条**不是靠自觉**：`src/lib.rs` 和 `src/main.rs` 顶上写了
  `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`，
  `make lint` / `make verify` 会当场报错。测试代码自动放行，随便断言。
  ```
  写文档里的规矩模型会忘，写成编译期的 deny 它忘不掉。
  ```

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
- 修真问题时先加测试复现，再改代码。用真证书图片的行序，不要自造「看起来差不多」的输入。
  **真图和自造图的差异已经坑过两次**（西马、榆林）。
- 改完源码必须 `cargo build`——只跑 `cargo test` 不会更新 `target/debug/ferry`，
  验 CLI 行为时用的还是旧二进制。

## 构建环境（macOS）

libmtp 是 C 库，需要这三个环境变量，Makefile 已收好，直接 `make build`：
```
LIBCLANG_PATH=/Library/Developer/CommandLineTools/usr/lib
BINDGEN_EXTRA_CLANG_ARGS="-I/opt/homebrew/include -F/opt/homebrew/Frameworks"
PATH="$(pwd)/scripts:$PATH"      # scripts/pkg-config 是给 libmtp 写的替身
```
OCR 用 `swiftc -O` 编译后缓存在 `~/.ferry/cache/`，不要直接 `swift ocr.swift`（会被 SIGKILL）。

## 边界（不做）

- 不伪造 FIT 文件冒充真实跑步——会污染 PR 和训练负荷。成绩单走「手动添加活动」。
- 不上云、不建账号、不碰未开放接口、不做订阅。
- **不做网页，不做小程序，不做 App**（2026-11-29 定）。传歌要 USB、写账号要密码，
  这两件事在浏览器和小程序里要么做不到、要么不该做；一旦有服务端，文件就得先上传，
  和「东西全留在本机」直接冲突。要降门槛就降操作门槛（双击 → 拖 → 回车），
  不要换形态。理由写在 `docs/positioning.md`。
- 佳明官方没有写活动的接口；写账号必须用户登录态，这一环按设计只能本人操作。
