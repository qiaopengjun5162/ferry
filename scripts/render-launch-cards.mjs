// 把 docs/launch/cards.html 的 9 张 1080x1440 卡片导出为 PNG + GIF，
// 并把 docs/launch/cover.html 导出为 900x500 公众号封面 PNG。
// 用法：NODE_PATH="$(npm root -g)" node scripts/render-launch-cards.mjs
// 依赖：Google Chrome、全局 playwright-core、ffmpeg（仅出宣传图，不是项目依赖）。
import { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright-core');

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const html = resolve(root, 'docs/launch/cards.html');
const coverHtml = resolve(root, 'docs/launch/cover.html');
const outDir = resolve(root, 'docs/launch/cards');
mkdirSync(outDir, { recursive: true });

const executablePath = process.env.CHROME_PATH ||
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

const FRAMES = 24;
const DURATION_MS = 2400;
const browser = await chromium.launch({ headless: true, executablePath });
const page = await browser.newPage({ viewport: { width: 1080, height: 1440 }, deviceScaleFactor: 1 });
await page.goto(`file://${html}`, { waitUntil: 'networkidle' });
const cards = page.locator('.card');
const count = await cards.count();
const framesRoot = mkdtempSync(join(tmpdir(), 'ferry-cards-'));

async function setTime(locator, ms) {
  await locator.evaluate((el, time) => {
    const list = el.getAnimations({ subtree: true });
    if (!list.length) return 0;
    for (const a of list) {
      a.pause();
      a.currentTime = time;
    }
    return list.length;
  }, ms);
}

for (let i = 0; i < count; i++) {
  const card = cards.nth(i);
  const num = String(i + 1).padStart(2, '0');
  const png = resolve(outDir, `card-${num}.png`);
  await setTime(card, DURATION_MS / 2);
  await card.screenshot({ path: png });
  console.log(png);

  const frameDir = join(framesRoot, num);
  mkdirSync(frameDir, { recursive: true });
  for (let f = 0; f < FRAMES; f++) {
    await setTime(card, (f / FRAMES) * DURATION_MS);
    await card.screenshot({ path: join(frameDir, `frame-${String(f).padStart(2, '0')}.png`) });
  }
  const gif = resolve(outDir, `card-${num}.gif`);
  execFileSync('ffmpeg', [
    '-y', '-loglevel', 'error',
    '-framerate', String(FRAMES / (DURATION_MS / 1000)),
    '-i', join(frameDir, 'frame-%02d.png'),
    '-vf', 'split[s0][s1];[s0]palettegen=max_colors=96:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle',
    '-loop', '0',
    gif,
  ]);
  console.log(gif);
}

const coverPage = await browser.newPage({ viewport: { width: 900, height: 500 }, deviceScaleFactor: 1 });
await coverPage.goto(`file://${coverHtml}`, { waitUntil: 'networkidle' });
const coverOut = resolve(root, 'docs/launch/article-cover.png');
await coverPage.locator('.cover').screenshot({ path: coverOut });
console.log(coverOut);

await browser.close();
rmSync(framesRoot, { recursive: true, force: true });
