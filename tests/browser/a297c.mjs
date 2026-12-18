// A-297: redo (Cmd/Ctrl+Shift+Z, Ctrl+Y), Escape keeps typed text, every shape-menu item has an
// accessible name, and the Arrow entry draws with an arrowhead even after heads were switched off.
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const items = (p) => p.evaluate(() => { try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a || []; } catch (e) { return []; } });
const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1400, height: 800 } });
  const p = await ctx.newPage();
  await p.goto(BASE + '/'); await p.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {}); await sleep(600);
  const drag = async (x0, y0, x1, y1) => { await p.mouse.move(x0, y0); await p.mouse.down(); for (let i = 1; i <= 20; i++) await p.mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20); await p.mouse.up(); await sleep(300); };

  // shape menu names
  await p.click('#shapeBtn'); await sleep(150);
  const unnamed = await p.evaluate(() => [...document.querySelectorAll('#shapeMenu [data-shape]')].filter(b => !((b.getAttribute('aria-label') || '').trim() || (b.textContent || '').trim())).map(b => b.dataset.shape));
  ok('every shape-menu item has an accessible name', unnamed.length === 0, unnamed.join(' '));

  // redo
  await p.click('#shapeMenu [data-shape=rect]'); await sleep(100);
  await drag(300, 250, 460, 410);
  const n0 = (await items(p)).length;
  ok('a square is drawn', n0 >= 1, String(n0));
  await p.keyboard.press('Control+z'); await sleep(300);
  const n1 = (await items(p)).length;
  ok('undo takes it away', n1 === n0 - 1, `${n0} -> ${n1}`);
  await p.keyboard.press('Control+Shift+z'); await sleep(300);
  const n2 = (await items(p)).length;
  ok('Ctrl+Shift+Z puts it back', n2 === n0, `${n1} -> ${n2}`);
  await p.keyboard.press('Control+z'); await sleep(300);
  await p.keyboard.press('Control+y'); await sleep(300);
  const n3 = (await items(p)).length;
  ok('Ctrl+Y puts it back', n3 === n0, String(n3));
  await p.keyboard.press('Control+y'); await sleep(300);
  ok('redo with nothing to redo does nothing', (await items(p)).length === n0);
  await p.keyboard.press('Control+z'); await sleep(300);
  await drag(600, 250, 700, 350);
  await p.keyboard.press('Control+Shift+z'); await sleep(300);
  ok('a new drawing drops the redo list', (await items(p)).length === 1);

  // Escape keeps the text
  await p.click('#textBtn'); await sleep(100);
  await p.mouse.click(300, 600); await sleep(300);
  await p.keyboard.type('keepme'); await p.keyboard.press('Escape');
  await p.waitForFunction(() => { try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.some(s => s.txt === 'keepme'); } catch (_) { return false; } }, null, { timeout: 4000 }).catch(() => {});
  const t = (await items(p)).filter(s => s.txt === 'keepme');
  ok('Escape while typing keeps the text', t.length === 1, JSON.stringify(t.map(x => x.txt)));

  // arrow with heads switched off
  await p.click('#headBtn'); await sleep(150); await p.click('#headMenu [data-head=none]'); await sleep(150);
  await p.click('#shapeBtn'); await sleep(150); await p.click('#shapeMenu [data-shape=line]'); await sleep(150);
  await p.click('#headBtn'); await sleep(150);
  const end = await p.evaluate(() => document.querySelector('#headMenu [data-head=end]')?.getAttribute('aria-checked'));
  ok('the Arrow entry switches an arrowhead on', end === 'true', String(end));
  await ctx.close();
} finally { await browser.close(); }
console.log(res.join('\n'));
process.exit(res.some(r => r.startsWith('FAIL')) ? 1 : 0);
