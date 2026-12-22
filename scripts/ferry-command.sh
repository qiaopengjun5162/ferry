#!/bin/zsh
# 双击这个文件就能用 Ferry，不用记任何命令。
# 如果 macOS 第一次说「无法验证开发者」：右键点它 → 打开 → 再点「打开」，只此一次。

# 装法不止一种，别写死一个路径：cargo install 装在 ~/.cargo/bin，
# .pkg 安装包装在 /usr/local/bin，Homebrew 在 /opt/homebrew/bin。
# 只认第一个的话，换个装法快捷方式就一口咬定「还没装」。
FERRY=""
for c in "$HOME/.cargo/bin/ferry" /usr/local/bin/ferry /opt/homebrew/bin/ferry; do
    if [ -x "$c" ]; then
        FERRY="$c"
        break
    fi
done

if [ -z "$FERRY" ]; then
    echo "还没装 ferry。"
    echo
    echo "跑一次安装包（双击 .pkg），或者到源码目录跑：just install"
    echo
    read -r "?按回车关掉这个窗口…"
    exit 1
fi

cd "$HOME" || exit 1
"$FERRY"

echo
read -r "?按回车关掉这个窗口…"
