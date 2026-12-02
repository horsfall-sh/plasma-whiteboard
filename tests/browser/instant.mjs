// A-185 2b, "instant ink", in headless Chromium against a local relay: the Pencil writes the moment
// it touches, with nothing waited for; while it writes the toolbar dims where it stands (nothing
// moves, nothing reflows); once a pen has been seen a finger pans the page and draws nothing; and
// the board is marked as a drawing surface (no browser scroll, zoom, selection or callout).
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const errs = [];
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
function watch(page, tag) {
  page.on('console', m => { if (m.type() === 'error' || m.type() === 'warning') errs.push(`${tag} console.${m.type()}: ${m.text()}`); });
  page.on('pageerror', e => errs.push(`${tag} pageerror: ${e.message}`));
}
// opacity of the canvases around a point: nothing drawn there means 0
const inkAt = (page, x, y, r = 6) => page.evaluate(([x, y, r]) => {
  let m = 0;
  for (const id of ['live', 'ink']) {
    const c = document.getElementById(id); const b = c.getBoundingClientRect();
    const cx = Math.round((x - b.left) * c.width / b.width); const cy = Math.round((y - b.top) * c.height / b.height);
    const d = c.getContext('2d').getImageData(cx - r, cy - r, 2 * r + 1, 2 * r + 1).data;
    for (let i = 3; i < d.length; i += 4) m = Math.max(m, d[i]);
  }
  return m;
}, [x, y, r]);
const rects = (page) => page.evaluate(() => ['bar', 'undo', 'penBtn', 'colorBtn', 'eraser'].map(id => { const b = document.getElementById(id).getBoundingClientRect(); return [id, Math.round(b.left), Math.round(b.top), Math.round(b.width), Math.round(b.height)].join(':'); }).join(' '));
const dimmed = (page) => page.evaluate(() => ({ drawing: document.body.classList.contains('drawing'), op: +getComputedStyle(document.getElementById('bar')).opacity }));

const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 }, hasTouch: true });
  const p = await ctx.newPage(); watch(p, 'A');
  await p.goto(BASE + '/');
  await p.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(500);
  await p.click('#penBtn'); await sleep(100);
  const cdp = await ctx.newCDPSession(p);
  const ev = (type, x, y, more = {}) => cdp.send('Input.dispatchMouseEvent', { type, ...more, x, y, pointerType: 'pen' });

  const before = await rects(p);
  ok('the board is a drawing surface: no browser touch gestures, selection or callout on it', await p.evaluate(() => {
    const live = getComputedStyle(document.getElementById('live')); const body = getComputedStyle(document.body);
    return live.touchAction === 'none' && body.touchAction === 'none' && (body.userSelect === 'none' || body.webkitUserSelect === 'none');
  }));

  // a pen goes down and moves once: ink is there at the next paint, 100 ms later at the latest
  await ev('mouseMoved', 400, 400);
  await ev('mousePressed', 400, 400, { button: 'left', buttons: 1, clickCount: 1 });
  await ev('mouseMoved', 440, 400, { button: 'left', buttons: 1 });
  await ev('mouseMoved', 480, 400, { button: 'left', buttons: 1 });
  await sleep(100);
  const wet = await inkAt(p, 450, 400);
  ok('a pen writes at once: ink shows within 100 ms of its first moves, the pen still down', wet > 0, `alpha ${wet}`);
  const d = await dimmed(p);
  ok('while it writes the toolbar dims', d.drawing && d.op < 0.5, JSON.stringify(d));
  ok('and dims in place: nothing on the bar moves or changes size', (await rects(p)) === before, `${before}  then  ${await rects(p)}`);
  await ev('mouseReleased', 480, 400, { button: 'left', buttons: 0, clickCount: 1 });
  await sleep(500);
  const e = await dimmed(p);
  ok('lifting the pen brings the toolbar back, in place', !e.drawing && e.op === 1 && (await rects(p)) === before, `${JSON.stringify(e)}`);

  // a pen has been seen: one finger neither writes nor pans (a resting hand), two fingers pan
  const touch = (type, pts) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: pts });
  const line0 = await inkAt(p, 450, 400);
  await touch('touchStart', [{ x: 600, y: 600 }]);
  for (let i = 1; i <= 6; i++) await touch('touchMove', [{ x: 600 + i * 15, y: 600 + i * 10 }]);
  await touch('touchEnd', []);
  await sleep(400);
  ok('one finger writes nothing and the page stays where it was', (await inkAt(p, 645, 630, 30)) === 0 && (await inkAt(p, 450, 400)) === line0 && line0 > 0, `${line0} ${await inkAt(p, 450, 400)}`);
  await touch('touchStart', [{ x: 600, y: 600 }, { x: 700, y: 600 }]);
  for (let i = 1; i <= 8; i++) await touch('touchMove', [{ x: 600, y: 600 + i * 30 }, { x: 700, y: 600 + i * 30 }]);
  await touch('touchEnd', []);
  await sleep(500);
  ok('two fingers pan the page, and write nothing', (await inkAt(p, 450, 400)) === 0 && (await inkAt(p, 650, 700, 40)) === 0, `${await inkAt(p, 450, 400)}`);
} catch (e) {
  errs.push('harness: ' + e.stack);
} finally {
  await browser.close();
}
console.log(res.join('\n'));
const noise = /favicon|willReadFrequently|fallback to software WebGL|GPU stall due to ReadPixels/;
const real = errs.filter(e => !noise.test(e));
console.log(`console/page errors: ${real.length}`);
for (const e of real.slice(0, 20)) console.log('  ' + e.slice(0, 300));
process.exit(res.some(r => r.startsWith('FAIL')) || real.length ? 1 : 0);
