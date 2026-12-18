// the eraser in headless Chromium against a local relay: it erases handwriting and nothing
// else, it never hides the grid, and holding it offers "Also erase into shapes".
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const errs = [];
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

function watch(page, tag) {
  page.on('console', m => { if (m.location().url.endsWith('/api/history')) return; /* a relay with no history answers 404 by design */ if (m.type() === 'error' || m.type() === 'warning') errs.push(`${tag} console.${m.type()}: ${m.text()}`); });
  page.on('pageerror', e => errs.push(`${tag} pageerror: ${e.message}`));
}
// How opaque one canvas is around a point of the page: 0 means nothing is drawn there. The
// diagram is on #base and handwriting on #ink, so this tells them apart. The grid is on
// neither: it is the background of #paper, under the canvases.
const at = (page, id, x, y, r = 2) => page.evaluate(([id, x, y, r]) => {
  const c = document.getElementById(id); const b = c.getBoundingClientRect();
  const cx = Math.round((x - b.left) * c.width / b.width); const cy = Math.round((y - b.top) * c.height / b.height);
  const d = c.getContext('2d').getImageData(cx - r, cy - r, 2 * r + 1, 2 * r + 1).data;
  let m = 0;
  for (let i = 3; i < d.length; i += 4) m = Math.max(m, d[i]);
  return m;
}, [id, x, y, r]);
// Pixels painted white on any canvas. The eraser used to paint white, and that hid the grid.
const white = (page, ids = ['base', 'ink', 'live']) => page.evaluate((ids) => {
  let n = 0;
  for (const id of ids) {
    const c = document.getElementById(id);
    const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    for (let i = 0; i < d.length; i += 4) if (d[i + 3] > 0 && d[i] >= 250 && d[i + 1] >= 250 && d[i + 2] >= 250) n++;
  }
  return n;
}, ids);
// What a person sees in one box of the page: a screenshot, decoded in a blank page of its own.
async function seen(page, dec, box) {
  await page.mouse.move(900, 700);
  const png = (await page.screenshot({ clip: box })).toString('base64');
  return dec.evaluate(async (b64) => {
    const img = new Image(); img.src = 'data:image/png;base64,' + b64; await img.decode();
    const c = document.createElement('canvas'); c.width = img.width; c.height = img.height;
    const x = c.getContext('2d'); x.drawImage(img, 0, 0);
    return Array.from(x.getImageData(0, 0, c.width, c.height).data);
  }, png);
}
const differ = (a, b) => { let n = a.length === b.length ? 0 : 1e9; for (let i = 0; i < a.length && i < b.length; i += 4) if (a[i] !== b[i] || a[i + 1] !== b[i + 1] || a[i + 2] !== b[i + 2]) n++; return n; };
const dark = (a) => { let n = 0; for (let i = 0; i < a.length; i += 4) if (a[i] < 250 || a[i + 1] < 250 || a[i + 2] < 250) n++; return n; };
async function drag(page, x0, y0, x1, y1, up = true) {
  await page.mouse.move(x0, y0); await page.mouse.down();
  for (let i = 1; i <= 20; i++) await page.mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20);
  if (up) await page.mouse.up();
}
// The grid is a choice made at every load, so a reload needs it again.
const gridOn = async (page) => { await page.click('#gridBtn'); await page.click('#gridMenu [data-grid=show]'); await sleep(300); };
const tool = (page) => page.evaluate(() => Array.from(document.querySelectorAll('#bar .tools[aria-pressed=true]')).map(b => b.id).join(','));
const eraserUi = (page) => page.evaluate(() => ({
  open: !document.getElementById('eraserMenu').hidden,
  all: document.getElementById('eraseAllBtn').getAttribute('aria-checked') === 'true',
  tint: document.getElementById('eraser').classList.contains('all'),
}));
const stored = (page) => page.evaluate(() => localStorage.getItem('wb.local') || '');
const count = (s, part) => s.split(part).length - 1;

// The drawing, in page px (the toolbar is the top 54 px). Handwriting runs along y = 400 from
// x = 300 to 640, across an arrow (they cross at x = 380) and the left edge of a square (x = 500).
const MID = { x: 440, y: 380, width: 50, height: 40 };    // between the arrow and the square
const EDGE = { x: 480, y: 389, width: 40, height: 12 };   // around the square's edge
const marks = async (page) => ({
  rubbed: [await at(page, 'ink', 350, 400), await at(page, 'ink', 450, 400), await at(page, 'ink', 540, 400)],
  beyond: await at(page, 'ink', 620, 400),
  edge: await at(page, 'base', 500, 395), top: await at(page, 'base', 500, 300), arrow: await at(page, 'base', 380, 400),
  onDiagram: await at(page, 'base', 450, 400),
});
const gone = (m) => m.rubbed.every(a => a === 0);
const whole = (m) => m.edge > 0 && m.top > 0 && m.arrow > 0;

const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const dec = await (await browser.newContext()).newPage();
  const p = await ctx.newPage(); watch(p, 'A');
  await p.goto(BASE + '/');
  // (the page's Content-Security-Policy refuses waitForFunction, so the waits are for selectors)
  await p.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  ok('the private board boots', await p.evaluate(() => document.body.classList.contains('local') && document.body.classList.contains('edit')));
  await gridOn(p);
  const grid = await seen(p, dec, MID); const gridEdge = await seen(p, dec, EDGE);
  ok('the grid shows on the bare board', dark(grid) > 0 && dark(gridEdge) > 0, `${dark(grid)} and ${dark(gridEdge)} px`);

  // a square, an arrow and a line of handwriting across both
  await p.click('#shapeBtn'); await p.click('#shapeMenu [data-shape=rect]');
  await drag(p, 500, 280, 760, 520); await sleep(200);
  await p.click('#shapeBtn'); await p.click('#shapeMenu [data-shape=line]');
  await drag(p, 330, 330, 430, 470); await sleep(200);
  await p.click('#penBtn');
  await drag(p, 300, 400, 640, 400); await sleep(400);
  let m = await marks(p);
  ok('handwriting is drawn on its own layer, over the diagram', m.rubbed.every(a => a > 0) && m.beyond > 0 && m.onDiagram === 0 && whole(m), JSON.stringify(m));
  ok('the handwriting covers some of the grid', differ(await seen(p, dec, MID), grid) > 0);

  // the eraser, as it comes: handwriting only
  await p.click('#eraser');
  ok('a tap takes the eraser up and shows no options', (await tool(p)) === 'eraser' && !(await eraserUi(p)).open, await tool(p));
  await drag(p, 320, 400, 580, 400, false); await sleep(300);
  m = await marks(p);
  ok('handwriting goes while the eraser is still down', gone(m) && m.beyond > 0, JSON.stringify(m));
  ok('and the shapes under the eraser stay, while it is still down', whole(m), JSON.stringify(m));
  await p.mouse.up();
  await drag(p, 320, 388, 580, 388); await drag(p, 320, 412, 580, 412); await sleep(500);
  m = await marks(p);
  ok('the eraser erases the handwriting it passes over', gone(m), JSON.stringify(m.rubbed));
  ok('it leaves the handwriting it did not reach', m.beyond > 0, String(m.beyond));
  ok('it erases no shape and no arrow', whole(m), JSON.stringify(m));
  ok('it paints nothing (no white on any canvas)', (await white(p)) === 0, String(await white(p)));
  let d = differ(await seen(p, dec, MID), grid);
  ok('the grid is not erased: where the eraser passed, the board looks as it did before the drawing', d === 0, `${d} px differ`);

  // the same from what was stored
  await sleep(2000);
  const saved = await stored(p);
  ok('the three passes are stored as handwriting-only eraser strokes', count(saved, '"c":"#fffffe"') === 3 && count(saved, '"c":"#ffffff"') === 0, `${count(saved, '"c":"#fffffe"')} and ${count(saved, '"c":"#ffffff"')}`);
  await p.reload();
  await p.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(800); await gridOn(p);
  m = await marks(p);
  ok('after a reload the handwriting is still erased and the shapes are whole', gone(m) && m.beyond > 0 && whole(m), JSON.stringify(m));
  d = differ(await seen(p, dec, MID), grid);
  ok('after a reload the grid still shows where the eraser passed', d === 0 && (await white(p)) === 0, `${d} px differ`);

  // hold the eraser: "Also erase into shapes"
  const eb = await p.locator('#eraser').boundingBox();
  const hold = async () => { await p.mouse.move(eb.x + eb.width / 2, eb.y + eb.height / 2); await p.mouse.down(); await sleep(600); const open = (await eraserUi(p)).open; await p.mouse.up(); await sleep(150); return open; };
  ok('the pen is in hand after a reload', (await tool(p)) === 'penBtn', await tool(p));
  const opened = await hold();
  let ui = await eraserUi(p);
  ok('holding the eraser opens its option, which stays open, and takes the eraser up', opened && ui.open && (await tool(p)) === 'eraser', JSON.stringify(ui) + ' ' + (await tool(p)));
  ok('"Also erase into shapes" is off until asked for', !ui.all && !ui.tint, JSON.stringify(ui));
  await p.click('#eraseAllBtn'); await sleep(100);
  ui = await eraserUi(p);
  ok('the option turns on, and the eraser button shows it', ui.all && ui.tint && ui.open, JSON.stringify(ui));
  await drag(p, 470, 395, 530, 395); await sleep(500);
  m = await marks(p);
  ok('with the option on the eraser goes into a shape', m.edge === 0 && m.top > 0 && m.arrow > 0, JSON.stringify(m));
  ok('a press on the board puts the option away', !(await eraserUi(p)).open);
  d = differ(await seen(p, dec, EDGE), gridEdge);
  ok('the grid is not erased with the option on either', d === 0 && (await white(p)) === 0, `${d} px differ`);
  await sleep(2000);
  ok('that pass is stored as an eraser stroke that goes into shapes', count(await stored(p), '"c":"#ffffff"') === 1, String(count(await stored(p), '"c":"#ffffff"')));
  await p.click('#undo'); await sleep(500);
  m = await marks(p);
  ok('undo brings the shape back', whole(m) && gone(m), JSON.stringify(m));
  ok('holding the eraser again keeps it in hand', (await hold()) && (await tool(p)) === 'eraser', await tool(p));
  await p.click('#eraseAllBtn'); await sleep(100);
  ui = await eraserUi(p);
  ok('the option turns off again', !ui.all && !ui.tint, JSON.stringify(ui));
  await drag(p, 470, 395, 530, 395); await sleep(500);
  m = await marks(p);
  ok('with the option off the same pass leaves the shape', whole(m), JSON.stringify(m));

  // a board from before: its eraser strokes still erase what they erased, and no longer the grid
  const before = saved.split('"c":"#fffffe"').join('"c":"#ffffff"');
  const ctx3 = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  await ctx3.addInitScript((v) => { try { if (!localStorage.getItem('wb.local')) localStorage.setItem('wb.local', v); } catch (_) { /* no storage on a blank page */ } }, before);
  const o = await ctx3.newPage(); watch(o, 'C');
  await o.goto(BASE + '/');
  await o.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(800); await gridOn(o);
  m = await marks(o);
  ok('an eraser stroke made before this version still erases handwriting and shapes', gone(m) && m.edge === 0 && m.arrow === 0 && m.top > 0 && m.beyond > 0, JSON.stringify(m));
  d = differ(await seen(o, dec, MID), grid) + differ(await seen(o, dec, EDGE), gridEdge);
  ok('and the grid shows through it', d === 0 && (await white(o)) === 0, `${d} px differ`);
  await ctx3.close();

  // two people: what one erases the other sees, while the eraser is still down
  await p.click('#shareBtn'); await sleep(300);
  await p.click('#shareNow').catch(e => errs.push('shareNow click: ' + e.message));
  await p.click('#shareGo').catch(e => errs.push('shareGo click: ' + e.message));
  await p.waitForURL(/\/b\//, { timeout: 8000 }).catch(() => {});
  await p.waitForSelector('#status.ok', { timeout: 8000 }).catch(() => {});
  const ctx2 = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const q = await ctx2.newPage(); watch(q, 'B');
  await q.goto(p.url());
  await q.waitForSelector('#status.ok', { timeout: 8000 }).catch(() => {});
  await sleep(1500);
  m = await marks(q);
  ok('a second person sees the erased handwriting gone and the shapes whole', gone(m) && m.beyond > 0 && whole(m), JSON.stringify(m));
  await p.click('#penBtn');
  await drag(p, 300, 600, 640, 600); await sleep(1000);
  const there = await at(q, 'ink', 450, 600);
  await p.click('#eraser');
  await drag(p, 380, 600, 520, 600, false); await sleep(1000);
  const live = await at(q, 'ink', 450, 600);
  ok('the second person sees handwriting go while the eraser is still down', there > 0 && live === 0, `${there}->${live}`);
  await p.mouse.up(); await sleep(1000);
  const ends = [await at(q, 'ink', 320, 600), await at(q, 'ink', 450, 600), await at(q, 'ink', 620, 600)];
  ok('and the rest of that line stays', ends[0] > 0 && ends[1] === 0 && ends[2] > 0 && whole(await marks(q)), JSON.stringify(ends));
  // the finished canvases only: the other person's eraser outline, with its white halo, is on the live canvas at their pointer
  const wq = await white(q, ['base', 'ink']);
  // where the white is, if there is any: canvas, count and bounding box, so a failure says what it is
  const whereWhite = wq === 0 ? '' : ' ' + JSON.stringify(await q.evaluate(() => ['base', 'ink', 'live'].map((id) => {
    const c = document.getElementById(id); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    let n = 0, x0 = 1e9, y0 = 1e9, x1 = -1, y1 = -1;
    for (let i = 0; i < d.length; i += 4) if (d[i + 3] > 0 && d[i] >= 250 && d[i + 1] >= 250 && d[i + 2] >= 250) { n++; const k = i / 4, x = k % c.width, y = (k / c.width) | 0; x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y); }
    return [id, n, n ? [x0, y0, x1, y1] : null];
  })));
  ok('nothing is painted white for the second person either', wq === 0, String(wq) + whereWhite);

  // the eraser's outline: at the pointer, as big as the eraser, and gone with the tool
  const ring = () => p.evaluate(() => { const r = document.getElementById('eraserRing'); const b = r.getBoundingClientRect(); return { hidden: r.hidden || b.width === 0, w: Math.round(b.width), x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }; });
  await p.click('#penBtn'); await p.mouse.move(700, 300); await sleep(100);
  ok('with the pencil the eraser outline is not shown', (await ring()).hidden, JSON.stringify(await ring()));
  await p.click('#eraser'); await p.mouse.move(700, 300); await p.mouse.move(710, 310); await sleep(100);
  const rg = await ring();
  ok('with the eraser the outline shows at the pointer, a few px wide at least', !rg.hidden && Math.abs(rg.x - 710) <= 2 && Math.abs(rg.y - 310) <= 2 && rg.w >= 6, JSON.stringify(rg));
  await p.click('#penBtn'); await sleep(100);
  ok('a change of tool puts the outline away', (await ring()).hidden, JSON.stringify(await ring()));
} catch (e) {
  errs.push('harness: ' + e.stack);
} finally {
  await browser.close();
}
console.log(res.join('\n'));
// Browser noise, not the page: the readback warning comes from the pixel reads above, the rest
// from headless Chromium's software WebGL.
const noise = /favicon|willReadFrequently|fallback to software WebGL|GPU stall due to ReadPixels/;
const real = errs.filter(e => !noise.test(e));
console.log(`console/page errors: ${real.length}`);
for (const e of real.slice(0, 20)) console.log('  ' + e.slice(0, 300));
process.exit(res.some(r => r.startsWith('FAIL')) || real.length ? 1 : 0);
