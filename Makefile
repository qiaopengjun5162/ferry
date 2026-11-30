# Ferry 的统一入口。所有检查、构建、测试都从这里走。
# 借鉴自 tyrchen/repoctl：新增自动化就加 target，不要在到处散落 shell 脚本。

# libmtp 是 C 库，需要 libclang 生成绑定；brew 装在 /opt/homebrew。
# 这几个变量原来每次都要手敲，收在这里一次搞定。
export LIBCLANG_PATH := /Library/Developer/CommandLineTools/usr/lib
export BINDGEN_EXTRA_CLANG_ARGS := -I/opt/homebrew/include -F/opt/homebrew/Frameworks
# scripts/pkg-config 是我们给 libmtp 写的极简替身，必须排在 PATH 最前面。
export PATH := $(CURDIR)/scripts:$(PATH)

OFFLINE ?= 1
ifeq ($(OFFLINE),1)
CARGO_FLAGS := --offline
else
CARGO_FLAGS :=
endif

# 演示稿：唯一真相是 slides/*.slide，pptx 是产物。
# 注意每次重建内部 id/时间戳都不同，字节永远不会一致——判断有没有变要用 deck-check，
# 别看 git diff。
DECK_DIR := docs/deck/Ferry-项目介绍
DECK_PPTX := Ferry-项目介绍.pptx

.PHONY: build test check lint fmt fmt-check verify clean-help release shortcut mutants probe \
        deck deck-check

## build: 编译出 target/debug/ferry
build:
	@cargo build $(CARGO_FLAGS)

## test: 跑全部单元测试
test:
	@cargo test $(CARGO_FLAGS)

## check: 只检查能否编译，最快
check:
	@cargo check $(CARGO_FLAGS)

## lint: 硬门槛——任何 warning 都算失败（clippy -D warnings）
lint:
	@cargo clippy --all-targets $(CARGO_FLAGS) -- -D warnings

## fmt-check: 检查格式（不改动文件）
fmt-check:
	@cargo fmt --all -- --check

## fmt: 自动格式化
fmt:
	@cargo fmt --all

## verify: 提交前跑这一条 = 格式 + 编译检查 + 严格 lint + 测试
verify: fmt-check check lint test
	@echo "全部通过。"

## release: 发布版编译
release:
	@cargo build --release $(CARGO_FLAGS)

## install: 编 release 并装到 ~/.cargo/bin，之后任何目录都能直接敲 ferry
install:
	@cargo install --path . --locked --force $(CARGO_FLAGS)
	@echo ""
	@command -v ferry >/dev/null && echo "装好了：$$(command -v ferry)" || \
		echo "已安装，但 ~/.cargo/bin 不在 PATH 里。加一行到 ~/.zshrc：export PATH=\"\$$HOME/.cargo/bin:\$$PATH\""

## clean-help: 显示所有可用命令
clean-help:
	@grep -E '^## ' Makefile | sed 's/^## /  /'

## shortcut: 在桌面放一个双击就能用的入口（macOS；DEST=/某处 可换位置）
shortcut:
	@sh scripts/make-shortcut.sh "$(DEST)"

## mutants: 变异测试——故意改坏源码，看测试抓不抓得住（慢；FILE=src/route.rs 只测一个文件）
mutants:
	@cargo mutants --jobs 4 $(if $(FILE),--file $(FILE),)

## probe: 真表上对比两个 MTP 后端（只读；手表要插着、处于 MTP 模式 PID 50a1）
probe:
	@cargo run $(CARGO_FLAGS) --example mtp_probe

## probe-write: 真表上验默认后端的写入闭环（传一首→读回校验→删掉；要 TEST_MP3）
probe-write:
	@test -n "$(TEST_MP3)" || { echo "用法：make probe-write TEST_MP3=/path/to/test.mp3"; exit 2; }
	@cargo run $(CARGO_FLAGS) --example pure_write_test -- "$(TEST_MP3)"

## deck: 从 slides/*.slide 重建演示稿（要 editor_sdk 在 localhost:39099；失败不动旧 pptx）
deck:
	@tmp=$$(mktemp -d) && cd "$(DECK_DIR)" && \
	  slidep create "$$tmp/out.pptx" >/dev/null && \
	  for f in slides/*.slide; do \
	    printf '  + %s\n' "$$f"; \
	    slidep upsert-dsl "$$tmp/out.pptx" --dsl-file "$$f" --page-index -1 >/dev/null || \
	      { echo "重建失败：$$f（旧 pptx 没动过）"; rm -rf "$$tmp"; exit 1; }; \
	  done && \
	  cp "$$tmp/out.pptx" "$(DECK_PPTX)" && rm -rf "$$tmp" && \
	  echo "重建完成：$(DECK_DIR)/$(DECK_PPTX)"

## deck-check: 现有 pptx 和 slides 是否还对得上（改了 .slide 忘了重建就会被抓）
deck-check:
	@tmp=$$(mktemp -d) && cd "$(DECK_DIR)" && \
	  slidep create "$$tmp/re.pptx" >/dev/null && \
	  for f in slides/*.slide; do \
	    slidep upsert-dsl "$$tmp/re.pptx" --dsl-file "$$f" --page-index -1 >/dev/null || \
	      { echo "重建失败：$$f"; rm -rf "$$tmp"; exit 1; }; \
	  done && \
	  slidep inspect "$$tmp/re.pptx" --out "$$tmp/re.md" >/dev/null && \
	  slidep inspect "$(DECK_PPTX)" --out "$$tmp/now.md" >/dev/null && \
	  tail -n +2 "$$tmp/re.md" > "$$tmp/a" && tail -n +2 "$$tmp/now.md" > "$$tmp/b" && \
	  if diff -q "$$tmp/a" "$$tmp/b" >/dev/null; then \
	    echo "一致：$(DECK_PPTX) 就是从 slides 出来的"; rm -rf "$$tmp"; \
	  else \
	    echo "对不上——slides 改了但 pptx 没重建（或者 pptx 被手改过）："; \
	    diff "$$tmp/b" "$$tmp/a" | head -30; rm -rf "$$tmp"; exit 1; \
	  fi
