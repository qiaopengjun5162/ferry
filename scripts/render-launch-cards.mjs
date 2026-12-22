// 把 docs/launch/cards.html 的 8 张 1080x1440 卡片导出为 PNG。
// 用法：NODE_PATH="$(npm root -g)" node scripts/render-launch-cards.mjs
// 依赖：已安装 Google Chrome + 全局 playwright-core（仅用于出宣传图，不是项目依赖）。
import { createRequire } from 'node:module';
import { mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright-core');

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const html = resolve(root, 'docs/launch/cards.html');
const outDir = resolve(root, 'docs/launch/cards');
mkdirSync(outDir, { recursive: true });

const executablePath = process.env.CHROME_PATH ||
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

const browser = await chromium.launch({ headless: true, executablePath });
const page = await browser.newPage({ viewport: { width: 1080, height: 1440 }, deviceScaleFactor: 1 });
await page.goto(`file://${html}`, { waitUntil: 'networkidle' });
const cards = page.locator('.card');
const count = await cards.count();
for (let i = 0; i < count; i++) {
  const out = resolve(outDir, `card-${String(i + 1).padStart(2, '0')}.png`);
  await cards.nth(i).screenshot({ path: out });
  console.log(out);
}
await browser.close();
