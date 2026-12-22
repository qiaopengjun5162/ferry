#!/bin/sh
# 造一个双击就能装的 macOS 安装包（.pkg）。
#
# 为什么要有它：Release 里的 tar.gz 已经能用，但拿到它的人得打开终端、建目录、解压、
# 必要时还得改 PATH——目标用户是「不想记命令」的人，这几步就足以让人放弃。
# .pkg 是 macOS 原生的双击安装，双击 → 输密码 → 完成。
#
# 装到 /usr/local/bin：这个目录在 macOS 的默认 PATH 里（/etc/paths），
# 装完不用改 .zshrc，也不用重开终端。
#
# 没有 Apple 开发者证书，包是未签名的：第一次打开会被 Gatekeeper 拦一次，
# 系统会引导用户去「隐私与安全性」里点「仍要打开」。这一步去不掉，除非花 99 美元/年
# 做 Developer ID 签名 + 公证。真实情况写在这里，别以为是自己打错了。

set -eu

die() {
    echo "$*" >&2
    exit 1
}

[ "$(uname -s)" = "Darwin" ] || die "只能在 macOS 上打这个包（pkgbuild 是 Apple 的工具）。"

cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
[ -n "$VERSION" ] || die "读不出 Cargo.toml 里的版本号。"

echo "==> 编译 release 二进制（${VERSION}）"
cargo build --release --locked

BIN=target/release/ferry
[ -x "$BIN" ] || die "没编出 ${BIN}。"

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/root" "$STAGE/pkgs"

# root 里放什么，就装什么：命令行 + 「应用程序」里的双击入口。
mkdir -p "$STAGE/root/usr/local/bin" "$STAGE/root/Applications" "$STAGE/pkgs"
cp "$BIN" "$STAGE/root/usr/local/bin/ferry"
chmod 755 "$STAGE/root/usr/local/bin/ferry"
cp scripts/ferry-command.sh "$STAGE/root/Applications/Ferry.command"
chmod 755 "$STAGE/root/Applications/Ferry.command"

# ad-hoc 签名：让签名内部自洽（不是公证，过不了 Gatekeeper，见文件头说明）。
if ! codesign --force --sign - "$STAGE/root/usr/local/bin/ferry" 2>/dev/null; then
    echo "    （ad-hoc 签名没成功，不影响安装）"
fi

# 清掉扩展属性：别把本机的 com.apple.provenance 之类的元数据带进包里。
# （pkgbuild 本身对每个文件都会额外记一条 0 字节的 ._ 附带条目——拿纯文本文件试也一样，
#  那是它的固定行为，装出来是个隐藏空文件，无害，不用管。）
xattr -cr "$STAGE/root" 2>/dev/null || true

echo "==> 组装组件包"
pkgbuild \
    --root "$STAGE/root" \
    --identifier com.qintopia.ferry \
    --version "$VERSION" \
    --install-location / \
    --scripts packaging/scripts \
    "$STAGE/pkgs/ferry-component.pkg" >/dev/null

# productbuild 不认「版本号」参数，只能在说明文件里替换占位符。
sed "s/@VERSION@/$VERSION/g" packaging/distribution.xml.in >"$STAGE/distribution.xml"

OUT="target/ferry-$VERSION-arm64.pkg"
rm -f "$OUT"

echo "==> 生成安装包"
productbuild \
    --distribution "$STAGE/distribution.xml" \
    --resources packaging/resources \
    --package-path "$STAGE/pkgs" \
    "$OUT" >/dev/null

echo "==> 自检安装包内容"
mkdir -p "$STAGE/verify"
pkgutil --expand-full "$OUT" "$STAGE/verify/pkg" >/dev/null
BIN_IN_PKG=$(find "$STAGE/verify/pkg" -path '*/Payload/usr/local/bin/ferry' -type f | head -1)
LAUNCHER_IN_PKG=$(find "$STAGE/verify/pkg" -path '*/Payload/Applications/Ferry.command' -type f | head -1)
[ -n "$BIN_IN_PKG" ] && [ -x "$BIN_IN_PKG" ] || die "安装包里没有可执行的 /usr/local/bin/ferry"
[ -n "$LAUNCHER_IN_PKG" ] && [ -x "$LAUNCHER_IN_PKG" ] || die "安装包里没有可执行的 /Applications/Ferry.command"
GOT_VERSION=$("$BIN_IN_PKG" --version 2>/dev/null || true)
[ "$GOT_VERSION" = "ferry $VERSION" ] || die "包内二进制版本是「${GOT_VERSION}」，期望「ferry $VERSION」"
echo "     ferry $VERSION ✓  /usr/local/bin/ferry ✓  /Applications/Ferry.command ✓"

echo
echo "打好了：$OUT"
echo "大小：$(du -h "$OUT" | awk '{print $1}')"
echo "校验：$(shasum -a 256 "$OUT" | awk '{print $1}')"
echo
echo "装之前想先看看里面有什么："
echo "  pkgutil --payload-files $OUT"
