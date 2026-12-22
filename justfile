# Ferry 的统一入口。所有检查、构建、测试都从这里走。
# 配方只写在这里；Makefile 只是给旧命令留的兼容壳，别在那里加逻辑。

# dotenv 不参与构建，行为跟原来的 Makefile 一致。
set dotenv-load := false

# 默认编译零系统依赖（纯 Rust MTP）。下面三个只是给 `libmtp` feature 用的：
# 那条退路要 brew install libmtp + libclang 生成绑定，scripts/pkg-config 是替身。
# 默认配置根本不碰它们，留着 export 不影响纯 Rust 那条路。
export LIBCLANG_PATH := "/Library/Developer/CommandLineTools/usr/lib"
export BINDGEN_EXTRA_CLANG_ARGS := "-I/opt/homebrew/include -F/opt/homebrew/Frameworks"
export PATH := justfile_directory() + "/scripts:" + env_var("PATH")

# OFFLINE=0 可以临时放开网络；默认离线，跟原来的 make OFFLINE=0 一致。
OFFLINE := env_var_or_default("OFFLINE", "1")
cargo_flags := if OFFLINE == "1" { "--offline" } else { "" }

# 演示稿：唯一真相是 slides/*.slide，pptx 是产物。
# 每次重建内部 id/时间戳都不同，字节永远不会一致——判断有没有变用 deck-check，
# 别看 git diff。
deck_dir := "docs/deck/Ferry-项目介绍"
deck_pptx := "Ferry-项目介绍.pptx"

# 这几个从环境变量读；命令行覆盖时赋值要写在配方名前：
# just FILE=src/route.rs mutants。Makefile 兼容壳仍支持老写法 make mutants FILE=...。
FILE := env_var_or_default("FILE", "")
# 退路那一份（src/device/libmtp.rs）在 feature 后面，变异测试要显式打开：
# just FILE=src/device/libmtp.rs FEATURES=libmtp mutants
FEATURES := env_var_or_default("FEATURES", "")
TEST_MP3 := env_var_or_default("TEST_MP3", "")
DEST := env_var_or_default("DEST", "")
# bench-fit 的点数（默认 5 万，N=200000 加量）
N := env_var_or_default("N", "")
# 发布预检的目标版本（默认读 Cargo.toml）
VERSION := env_var_or_default("VERSION", "")

# build: 编译出 target/debug/ferry
build:
    cargo build {{ cargo_flags }}

# test: 跑全部单元测试
test:
    cargo test {{ cargo_flags }}

# check: 只检查能否编译，最快
check:
    cargo check {{ cargo_flags }}

# lint: 硬门槛——任何 warning 都算失败（clippy -D warnings）
lint:
    cargo clippy --all-targets {{ cargo_flags }} -- -D warnings

# fmt-check: 检查格式（不改动文件）
fmt-check:
    cargo fmt --all -- --check

# fmt: 自动格式化
fmt:
    cargo fmt --all

# 下面三条只在开了 libmtp feature 时编译，verify 也要跑，防退路腐化。
# check-libmtp: 检查退路能否编译（--features libmtp）
check-libmtp:
    cargo check {{ cargo_flags }} --features libmtp
# lint-libmtp: 退路的严格 lint
lint-libmtp:
    cargo clippy --all-targets {{ cargo_flags }} --features libmtp -- -D warnings
# test-libmtp: 退路的单元测试
test-libmtp:
    cargo test {{ cargo_flags }} --features libmtp

# verify: 提交前跑这一条 = 格式 + 两条配置各自编译/lint/测试 + 证明诚实门禁
# 默认（纯 Rust，零系统依赖）+ libmtp（显式退路）。两条都绿才算绿。
verify: fmt-check check lint test check-libmtp lint-libmtp test-libmtp proof-honesty
    @echo "全部通过：默认 + libmtp 退路两条配置。"

# release: 发布版编译
release:
    cargo build --release {{ cargo_flags }}

# install: 装纯 Rust 版（默认，零系统依赖），任何目录都能敲 ferry
install:
    cargo install --path . --locked --force {{ cargo_flags }}
    @echo ""
    @command -v ferry >/dev/null && echo "装好了：$(command -v ferry)" || echo '已安装，但 ~/.cargo/bin 不在 PATH 里。加一行到 ~/.zshrc：export PATH="$HOME/.cargo/bin:$PATH"'

# install-libmtp: 逃生暗门——装带老后端的版本（先 brew install libmtp）
install-libmtp:
    cargo install --path . --locked --force {{ cargo_flags }} --features libmtp
    @echo ""
    @echo "装好了带 libmtp 退路的版本。要用老后端：FERRY_MTP_BACKEND=libmtp ferry ..."
    @command -v ferry >/dev/null && echo "路径：$(command -v ferry)" || echo '~/.cargo/bin 不在 PATH 里，加：export PATH="$HOME/.cargo/bin:$PATH"'

# pkg: 打 macOS 双击安装包（装到 /usr/local/bin，不用终端、不改 PATH）
pkg:
    @sh scripts/build-pkg.sh

# clean-help: 显示所有可用命令
clean-help:
    @just --list

# shortcut: 在桌面放一个双击就能用的入口（macOS；DEST=/某处 可换位置）
shortcut:
    @sh scripts/make-shortcut.sh "{{ DEST }}"

# mutants: 变异测试——故意改坏源码，看测试抓不抓得住（慢；FILE=src/route.rs 只测一个文件）
# 已判定等价的变异写在 .cargo/mutants.toml，跑完剩下的每一条都该有说法。
mutants:
    cargo mutants --jobs 4 {{ if FEATURES == "" { "" } else { "--features " + FEATURES } }} {{ if FILE == "" { "" } else { "--file " + FILE } }}

# kani: 连接状态机 Kani 有界模型检查（逐条隔离；结果绑源码 sha256 写 proofs/kani_results.tsv）
kani:
    bash scripts/kani.sh
# kani-force: 忽略已有 PASS 记录，全部重跑
kani-force:
    bash scripts/kani.sh --force

# lean-build: 编译 Lean 独立规格 + 全称定理，并核对 #print axioms 与 axioms.txt 一致
lean-build:
    #!/usr/bin/env sh
    set -eu
    cd formal/connection
    lake build
    tmp=$(mktemp)
    trap 'rm -f "$tmp"' EXIT
    printf 'import ConnectionSpec\n#print axioms Ferry.Connection.opened_never_garmin_mode\n#print axioms Ferry.Connection.single_garmin_usb_waits_or_reports\n#print axioms Ferry.Connection.empty_list_wait_or_no_device\n' | lake env lean --stdin > "$tmp"
    diff -u axioms.txt "$tmp"

# parity-table: 从 Lean 独立规格重新生成 228 组对账表（成功才覆盖旧表）
parity-table:
    #!/usr/bin/env sh
    set -eu
    cd formal/connection
    tmp=$(mktemp)
    trap 'rm -f "$tmp"' EXIT
    lake exe parity > "$tmp"
    mv "$tmp" parity_table.csv

# proof-honesty: 承诺 ↔ 证据 ↔ 源码 ↔ 文档台账 四方核对（含 14 个负向样本必须能红）
proof-honesty:
    cargo test {{ cargo_flags }} --test proof_honesty

# proof-status: 从 proofs/promises.tsv + ledger.tsv 重新生成 docs/connection.md 的台账块
proof-status:
    FERRY_PROOF_WRITE=1 cargo test {{ cargo_flags }} --test proof_honesty -- --exact 证明诚实门禁

# formal-check: 形式化层本机全量复核（Lean 编译 + Kani + proof-honesty）
formal-check: lean-build kani proof-honesty

# release-preflight: 发布前 fail-closed 检查（借鉴 factseal ops-change-safety）
# 检查：已跟踪文件干净、Cargo.lock 版本一致、CHANGELOG 有条目、标签不存在、门禁与形式化全过
release-preflight:
    #!/usr/bin/env sh
    set -eu
    version="{{VERSION}}"
    if [ -z "$version" ]; then
      version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
    fi
    [ -n "$version" ] || { echo "读不出 Cargo.toml 的版本号"; exit 1; }
    echo "==> 发布预检 v$version"
    if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
      echo "已跟踪文件有未提交改动，先提交再发布："
      git status --short --untracked-files=no
      exit 1
    fi
    lockver=$(awk '/^name = "ferry"$/{f=1;next} f&&/^version =/{gsub(/"/,"",$3);print $3;exit}' Cargo.lock)
    [ "$lockver" = "$version" ] || { echo "Cargo.lock 里 ferry 是 $lockver，与 $version 不一致"; exit 1; }
    grep -q "^## \[$version\]" CHANGELOG.md || { echo "CHANGELOG 没有 [$version] 条目"; exit 1; }
    if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
      echo "标签 v$version 已存在（发布不可重放）"; exit 1
    fi
    echo "==> proof-honesty + verify + formal-check"
    just proof-honesty
    just verify
    just formal-check
    echo "预检通过。下一步："
    echo "  just pkg"
    echo "  (cd target/release && tar czf ferry-$version-arm64.tar.gz ferry)"
    echo "  git tag -a v$version -m \"v$version\" && git push origin master && git push origin v$version"

# bench-fit: FIT 解码基准（默认 5 万点；N=200000 加量）。改解码逻辑前后各跑一次对比
bench-fit:
    cargo run --release --example fit_bench -- {{ if N == "" { "" } else { N } }}

# probe: 真表对比两个 MTP 后端（只读，要插表且 PID 50a1；需 libmtp feature）
probe:
    cargo run {{ cargo_flags }} --features libmtp --example mtp_probe

# probe-write: 真表上验默认后端的写入闭环（传一首→读回校验→删掉；要 TEST_MP3）
probe-write:
    @test -n "{{ TEST_MP3 }}" || { echo "用法：just probe-write TEST_MP3=/path/to/test.mp3"; exit 2; }
    cargo run {{ cargo_flags }} --example pure_write_test -- "{{ TEST_MP3 }}"

# deck: 从 slides/*.slide 重建演示稿（要 editor_sdk 在 localhost:39099；失败不动旧 pptx）
deck:
    #!/usr/bin/env sh
    set -eu
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cd "{{ deck_dir }}"
    slidep create "$tmp/out.pptx" >/dev/null
    for f in slides/*.slide; do
      printf '  + %s\n' "$f"
      slidep upsert-dsl "$tmp/out.pptx" --dsl-file "$f" --page-index -1 >/dev/null || {
        echo "重建失败：$f（旧 pptx 没动过）"
        exit 1
      }
    done
    cp "$tmp/out.pptx" "{{ deck_pptx }}"
    echo "重建完成：{{ deck_dir }}/{{ deck_pptx }}"

# deck-check: 现有 pptx 和 slides 是否还对得上（改了 .slide 忘了重建就会被抓）
deck-check:
    #!/usr/bin/env sh
    set -eu
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cd "{{ deck_dir }}"
    slidep create "$tmp/re.pptx" >/dev/null
    for f in slides/*.slide; do
      slidep upsert-dsl "$tmp/re.pptx" --dsl-file "$f" --page-index -1 >/dev/null || {
        echo "重建失败：$f"
        exit 1
      }
    done
    slidep inspect "$tmp/re.pptx" --out "$tmp/re.md" >/dev/null
    slidep inspect "{{ deck_pptx }}" --out "$tmp/now.md" >/dev/null
    tail -n +2 "$tmp/re.md" > "$tmp/a"
    tail -n +2 "$tmp/now.md" > "$tmp/b"
    if diff -q "$tmp/a" "$tmp/b" >/dev/null; then
      echo "一致：{{ deck_pptx }} 就是从 slides 出来的"
    else
      echo "对不上——slides 改了但 pptx 没重建（或者 pptx 被手改过）："
      diff "$tmp/b" "$tmp/a" | head -30 || true
      exit 1
    fi

# launch-cards: 重新渲染 docs/launch/cards.html 为 8 张 PNG（需要 Chrome + 全局 playwright-core）
launch-cards:
    NODE_PATH="$(npm root -g)" node scripts/render-launch-cards.mjs
