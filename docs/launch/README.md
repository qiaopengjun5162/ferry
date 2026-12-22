# Ferry 发布物料（launch）

面向小红书 / 公众号 / 即刻等渠道的对外说明物料。

## 文件

- `cards.html`：9 张 1080×1440 小红书卡片源文件（纸刊风 HTML/CSS + 轻动效）
- `cards/card-01.png` ~ `card-09.png`：静态图；`card-01.gif` ~ `card-09.gif`：动图（24 帧循环）
- `cover.html` / `article-cover.png`：900×500 公众号封面源文件与成图
- `xiaohongshu.md`：小红书标题 / 正文 / 话题 / 配图顺序
- `xhs-note.txt`：小红书纯正文（MoonPub `xhs-package --copy-file` 使用）
- `article.md`：长文章（GitHub、公众号、博客可直接改）
- `moonpub-article.md`：MoonPub 公众号版长文源稿（已推公众号草稿，media_id `100020844`）

## 重新渲染卡片

改完 `cards.html` 后，在仓库根目录运行：

```bash
just launch-cards
```

（等价于 `NODE_PATH="$(npm root -g)" node scripts/render-launch-cards.mjs`）

依赖：本机已安装 Google Chrome 和全局 `playwright-core`（仅用于出宣传图，不是项目依赖）。

## 发布前检查

- [ ] 图片顺序：`cards/card-01.gif` … `card-09.gif`（静态备用同名 `.png`）
- [ ] 把文案里的 GitHub 链接改成实际链接（`github.com/qiaopengjun5162/ferry`）
- [ ] 明确写出边界：macOS、USB、未签名首次允许、Forerunner 265 真机验证
- [ ] 不承诺「AI 教练 / 伤病预测 / 无线直传」

## MoonPub 发布

- 公众号：`moonpub-article.md` 已用 MoonPub 推到公众号草稿（标题「AI 会写计划，但写不进你的佳明手表」，`paper-red` 主题，media_id `100020865`，手机预览已发；旧稿 100020844 已删）
- 小红书图文：已通过 MoonPub 发布「佳明本地摆渡工具 Ferry」（note-01，9 图，success 页返回，台账已记）
- 小红书长文：已通过 MoonPub 发布「把 AI 计划送进佳明」（3410 字符，success 页返回，台账已记；长文通道不导入图片，7 张图需手动补）
  - 包目录：`~/Code/Rust/moonpub/output/ferry-garmin-local-bridge/xhs-package`
  - 生成：`moonpub xhs-package <archive> --out <pkg> --titles "佳明本地摆渡工具 Ferry" --tags "佳明|Garmin|跑步|AI训练|效率工具" --copy-file docs/launch/xhs-note.txt`
  - dry-run：`moonpub xhs-publish <pkg> --note note-01`
  - 真发：`MOONPUB_XHS_DAILY_CAP=5 moonpub xhs-publish <pkg> --note note-01 --execute`
  - 长文：`MOONPUB_XHS_DAILY_CAP=7 moonpub xhs-longform docs/launch/moonpub-article.md --title "把 AI 计划送进佳明" --tags "佳明,Garmin,跑步,AI" --execute`
  - 注：小红书图文上传只接受 jpg/jpeg/png/webp，GIF 不能作为图文上传；MoonPub 自动转静态 JPG 帧。动画版 GIF 留在 `cards/*.gif`，如要动态需改发视频/实况图。
