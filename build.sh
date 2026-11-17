#!/bin/bash
# 编译脚本：把 libmtp 系统库的链接参数配置好。
#
# 背景：底层 libmtp-rs 需要 pkg-config 找到系统的 libmtp 库。
# 这台 Mac 上 brew 装 pkgconf 一直卡在下载，所以仓库里放了一个最小的
# scripts/pkg-config 替身，只回答 libmtp 的查询，指向 Homebrew 的安装位置。
# 若哪天系统装上了真正的 pkg-config，脚本会自动优先用它（见下方 PATH 顺序）。
set -e
cd "$(dirname "$0")" || exit 1

export LIBCLANG_PATH=/Library/Developer/CommandLineTools/usr/lib
export BINDGEN_EXTRA_CLANG_ARGS="-I/opt/homebrew/include -F/opt/homebrew/Frameworks"

if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists libmtp 2>/dev/null; then
  echo "使用系统 pkg-config"
  cargo build "$@"
else
  echo "使用仓库内的 pkg-config 替身（scripts/pkg-config）"
  chmod +x scripts/pkg-config
  PATH="$(pwd)/scripts:$PATH" cargo build "$@"
fi
