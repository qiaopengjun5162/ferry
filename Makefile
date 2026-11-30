# 兼容旧命令的薄壳。真正的配方只在 justfile 里，别在这里加逻辑。
# 老写法（make mutants FILE=...）照常能用；新写法（just FILE=... mutants）也行。

OFFLINE ?= 1
export OFFLINE
export FILE
export TEST_MP3
export DEST

.PHONY: build test check lint fmt fmt-check verify clean-help release install shortcut \
        mutants probe probe-write deck deck-check

build test check lint fmt fmt-check verify clean-help release install shortcut \
mutants probe probe-write deck deck-check:
	@just $@
