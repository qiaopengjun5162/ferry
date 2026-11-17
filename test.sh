#!/bin/bash
# 运行单元测试（纯逻辑测试，不需要连接手表）
set -e
cd "$(dirname "$0")" || exit 1

export LIBCLANG_PATH=/Library/Developer/CommandLineTools/usr/lib
export BINDGEN_EXTRA_CLANG_ARGS="-I/opt/homebrew/include -F/opt/homebrew/Frameworks"

if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists libmtp 2>/dev/null; then
  cargo test "$@"
else
  chmod +x scripts/pkg-config
  PATH="$(pwd)/scripts:$PATH" cargo test "$@"
fi
