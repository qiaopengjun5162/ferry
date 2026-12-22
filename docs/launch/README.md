# Ferry 发布物料（launch）

面向小红书 / 公众号 / 即刻等渠道的对外说明物料。

## 文件

- `cards.html`：9 张 1080×1440 小红书卡片源文件（纸刊风 HTML/CSS + 轻动效）
- `cards/card-01.png` ~ `card-09.png`：静态图；`card-01.gif` ~ `card-09.gif`：动图（24 帧循环）
- `cover.html` / `article-cover.png`：900×500 公众号封面源文件与成图
- `xiaohongshu.md`：小红书标题 / 正文 / 话题 / 配图顺序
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

- [ ] 图片顺序：`cards/card-01.png` … `card-08.png`
- [ ] 把文案里的 GitHub 链接改成实际链接（`github.com/qiaopengjun5162/ferry`）
- [ ] 明确写出边界：macOS、USB、未签名首次允许、Forerunner 265 真机验证
- [ ] 不承诺「AI 教练 / 伤病预测 / 无线直传」
