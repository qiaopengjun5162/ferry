# Ferry 的统一入口。所有检查、构建、测试都从这里走。
# 配方只写在这里；Makefile 只是给旧命令留的兼容壳，别在那里加逻辑。

# dotenv 不参与构建，行为跟原来的 Makefile 一致。
set dotenv-load := false

# libmtp 是 C 库，需要 libclang 生成绑定；brew 装在 /opt/homebrew。
export LIBCLANG_PATH := "/Library/Developer/CommandLineTools/usr/lib"
export BINDGEN_EXTRA_CLANG_ARGS := "-I/opt/homebrew/include -F/opt/homebrew/Frameworks"
# scripts/pkg-config 是我们给 libmtp 写的极简替身，必须排在 PATH 最前面。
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
TEST_MP3 := env_var_or_default("TEST_MP3", "")
DEST := env_var_or_default("DEST", "")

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

# verify: 提交前跑这一条 = 格式 + 编译检查 + 严格 lint + 测试
verify: fmt-check check lint test
    @echo "全部通过。"

# release: 发布版编译
release:
    cargo build --release {{ cargo_flags }}

# install: 编 release 并装到 ~/.cargo/bin，之后任何目录都能直接敲 ferry
install:
    cargo install --path . --locked --force {{ cargo_flags }}
    @echo ""
    @command -v ferry >/dev/null && echo "装好了：$(command -v ferry)" || echo '已安装，但 ~/.cargo/bin 不在 PATH 里。加一行到 ~/.zshrc：export PATH="$HOME/.cargo/bin:$PATH"'

# clean-help: 显示所有可用命令
clean-help:
    @just --list

# shortcut: 在桌面放一个双击就能用的入口（macOS；DEST=/某处 可换位置）
shortcut:
    @sh scripts/make-shortcut.sh "{{ DEST }}"

# mutants: 变异测试——故意改坏源码，看测试抓不抓得住（慢；FILE=src/route.rs 只测一个文件）
mutants:
    cargo mutants --jobs 4 {{ if FILE == "" { "" } else { "--file " + FILE } }}

# probe: 真表上对比两个 MTP 后端（只读；手表要插着、处于 MTP 模式 PID 50a1）
probe:
    cargo run {{ cargo_flags }} --example mtp_probe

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
