#!/bin/sh
# 在桌面上放一个双击就能用的 Ferry 入口（只在 macOS 上有意义）。
#
# 为什么是 .command 而不是 .app：
# 传歌要显示进度、登录要输密码，这些都发生在终端里。做成 .app 反而要么看不见，
# 要么得申请「控制终端」的自动化权限——一个本地小工具，不值得让用户点两次授权。
# .command 由 Finder 直接交给 Terminal 执行，不弹任何权限框。

set -eu

DEST="${1:-$HOME/Desktop}"
TARGET="$DEST/Ferry.command"

if [ "$(uname -s)" != "Darwin" ]; then
    echo "这个快捷方式是给 macOS 的。其它系统直接敲 ferry 就行。"
    exit 1
fi

if [ ! -d "$DEST" ]; then
    echo "找不到目录：$DEST"
    exit 1
fi

cat > "$TARGET" <<'EOS'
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
EOS

chmod +x "$TARGET"

echo "放好了：$TARGET"
echo
echo "以后这么用："
echo "  1. 双击它"
echo "  2. 把歌、跑步记录或者成绩单照片拖进弹出的窗口"
echo "  3. 回车"
