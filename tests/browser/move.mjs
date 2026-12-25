// the board stays drawn while it is moved and zoomed (A-278), in headless Chromium against a
// local relay, on a made-up private board of 49 items and one more off to the right: 4 frames,
// 21 shapes, 24 labelled arrows. A wheel pan and a Ctrl+wheel zoom are driven one step a frame,
// so the page never comes to rest; in every such frame the canvases are drawn at the view shown,
// the shape that was off screen is there as it comes in, and the frame's work, input handling and drawing, is timed (p50, p95).
// After the pan back the picture is the one the page started with, pixel for pixel.
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const errs = [];
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

// ---- the made-up board
const items = [];
// a stored point is x, y, pressure; w is in board units, the page's own pen
const item = (id, [x0, y0, x1, y1], sh) => items.push({ id, l: 1, c: '#111111', w: 0.004, pts: [x0, y0, 0.5, x1, y1, 0.5], sh });
const boxes = [];
const box = (kind, x, y, w, h, extra = {}) => {
  const n = `n${boxes.length}`;
  item(`box${boxes.length}`, [x, y, x + w, y + h], { k: kind, n, f: false, ...extra });
  boxes.push({ n, x, y, w, h });
};
[[0, 0], [0.52, 0], [0, 0.3], [0.52, 0.3]].forEach(([x, y], i) => item(`frame${i}`, [x, y, x + 0.48, y + 0.27], { k: 'frame', n: `f${i}`, f: false, l: `Group ${i + 1}` }));
const kinds = ['rect', 'ellipse', 'rect', 'cyl', 'rect'];
for (const [fx, fy] of [[0, 0], [0.52, 0], [0, 0.3], [0.52, 0.3]]) {
  [[0.03, 0.05], [0.19, 0.05], [0.35, 0.05], [0.09, 0.17], [0.29, 0.17]].forEach(([x, y], i) =>
    box(kinds[i], fx + x, fy + y, 0.09, 0.05, { l: `part ${boxes.length + 1}` }));
}
// the one off to the right, filled, so that its pixels are easy to find
box('rect', 1.6, 0.2, 0.15, 0.15, { f: true, fc: '#2563eb', l: 'far' });
const mid = (b) => [b.x + b.w / 2, b.y + b.h / 2];
const pairs = [[0, 1], [1, 2], [0, 3], [3, 4], [5, 6], [6, 7], [5, 8], [8, 9], [10, 11], [11, 12], [10, 13], [13, 14],
  [15, 16], [16, 17], [15, 18], [18, 19], [2, 5], [7, 12], [4, 10], [9, 16], [12, 15], [14, 18], [1, 4], [11, 14]];
pairs.forEach(([a, b], i) => {
  const [ax, ay] = mid(boxes[a]), [bx, by] = mid(boxes[b]);
  item(`arrow${i}`, [ax, ay, bx, by], { k: 'line', h: 'end', a: { n: boxes[a].n, s: 1, t: 0.5 }, b: { n: boxes[b].n, s: 3, t: 0.5 }, l: `step ${i + 1}`, ...(i % 2 ? { rt: 'elbow' } : {}) });
});
const board = JSON.stringify({ v: 1, a: items, shelf: [], k: 1 });

// ---- the run
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
await ctx.addInitScript((board) => {
  if (!localStorage.getItem('wb.local')) localStorage.setItem('wb.local', board);
  const raw = window.requestAnimationFrame.bind(window);
  window.__raw = raw;
  window.__frames = null;
  window.requestAnimationFrame = (cb) => raw((t) => {
    const t0 = performance.now();
    cb(t);
    if (window.__frames) {
      // reading a pixel makes the browser finish the drawing it was asked for, inside the timing
      for (const id of ['base', 'ink']) document.getElementById(id).getContext('2d').getImageData(0, 0, 1, 1);
      window.__frames.set(t, (window.__frames.get(t) || 0) + performance.now() - t0);
    }
  });
}, board);
const p = await ctx.newPage();
p.on('console', m => { if (m.type() === 'error') errs.push(`console.${m.type()}: ${m.text()}`); });
p.on('pageerror', e => errs.push(`pageerror: ${e.message}`));
await p.goto(BASE + '/');
await p.waitForSelector('body.local.edit', { state: 'attached', timeout: 8000 }).catch(() => {});
await sleep(800);

const picture = () => p.evaluate(() => document.getElementById('base').toDataURL());
// The most opaque pixel a person sees between two screen columns: the canvas is moved by its
// transform when it is not drawn at the view, and what it does not reach is empty.
const seen = (x0, x1) => p.evaluate(([x0, x1]) => {
  const c = document.getElementById('base');
  const m = new DOMMatrix(c.style.transform || 'none');
  const k = c.width / c.clientWidth;
  const left = Math.max(0, Math.round((x0 - m.e) / m.a * k)), right = Math.min(c.width, Math.round((x1 - m.e) / m.a * k));
  if (right <= left) return 0;
  const d = c.getContext('2d').getImageData(left, 0, right - left, c.height).data;
  let max = 0;
  for (let i = 3; i < d.length; i += 4) max = Math.max(max, d[i]);
  return max;
}, [x0, x1]);

// `steps` wheel events, one a frame, with no rest between them
const drive = (steps, ev) => p.evaluate(async ([steps, ev]) => {
  const el = document.getElementById('live');
  const base = document.getElementById('base');
  let current = 0;
  const spent = [];   // per frame: the input handler and whatever the page drew in that frame
  for (let i = 0; i < steps; i++) {
    const t0 = performance.now();
    el.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, clientX: 640, clientY: 400, ...ev }));
    const handled = performance.now() - t0;
    // asked for after the page's own frame callback, so it runs after it in the same frame
    const ts = await new Promise(r => window.__raw(r));
    spent.push(handled + (window.__frames.get(ts) || 0));
    if (!base.style.transform) current++;
  }
  return { current, spent };
}, [steps, ev]);
// two drives, one after the other, as one
const join = (a, b) => ({ current: a.current + b.current, spent: a.spent.concat(b.spent) });

const pct = (a, q) => { const s = [...a].sort((x, y) => x - y); return s.length ? s[Math.min(s.length - 1, Math.floor(q * s.length))] : 0; };
const report = async (what, steps, { current, spent: t }) => {
  const drew = await p.evaluate(() => window.__frames.size);
  const line = `frames drawn in ${drew}, work per frame p50 ${pct(t, 0.5).toFixed(1)} ms, p95 ${pct(t, 0.95).toFixed(1)} ms, worst ${pct(t, 1).toFixed(1)} ms`;
  res.push(`INFO ${what}: drawn at the view in ${current} of ${steps} frames; ${line}`);
  ok(`${what}: the board is drawn at the view shown in every frame`, current === steps, `(${current} of ${steps})`);
  ok(`${what}: frame work p95 under 16 ms`, t.length > 0 && pct(t, 0.95) < 16, `(${pct(t, 0.95).toFixed(1)} ms)`);
};
const measure = () => p.evaluate(() => { window.__frames = new Map(); });

const there = await seen(0, 1280);
if (!there) res.push('INFO nothing on the diagram canvas: ' + JSON.stringify(await p.evaluate(() => {
  const painted = (id) => {
    const c = document.getElementById(id); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    let n = 0;
    for (let i = 3; i < d.length; i += 4) if (d[i]) n++;
    return { w: c.width, h: c.height, painted: n, transform: c.style.transform };
  };
  let a = [];
  try { a = JSON.parse(localStorage.getItem('wb.local')).a; } catch (e) { a = String(e); }
  const q = document.getElementById('paper').getBoundingClientRect();
  return { body: document.body.className, stored: a.length, shapes: a.length && a.filter(x => x.sh).length, base: painted('base'), ink: painted('ink'), paper: [q.left, q.top, q.width, q.height] };
})));
ok('the made-up board is there', there > 0);
const before = await picture();

await measure();
const first = await drive(90, { deltaX: 10, deltaY: 0 });
ok('mid-move, what comes into view is drawn: no empty strip at the edge', (await seen(1190, 1270)) > 0);
await report('pan', 120, join(first, await drive(30, { deltaX: 10, deltaY: 0 })));

await measure();
await report('pan back', 120, await drive(120, { deltaX: -10, deltaY: 0 }));
await sleep(600);
ok('at rest after the pan back the picture is the one it started with, pixel for pixel', (await picture()) === before);

await measure();
const inward = await drive(20, { deltaY: 4, ctrlKey: true });
await report('zoom', 40, join(inward, await drive(20, { deltaY: -4, ctrlKey: true })));
await sleep(600);

// a selected shape and its arrows follow the pointer: held by its left edge and dragged, its
// outline is on the live canvas where the pointer has got to
await p.click('#selectBtn'); await sleep(150);
const at = await p.evaluate(() => {
  const r = document.getElementById('paper').getBoundingClientRect();
  return { left: r.left, top: r.top, k: r.width / 3 };
});
const screen = (bx, by) => [at.left + (bx + 1) * at.k, at.top + (by + 9 / 16) * at.k];
const live = (x, y, r) => p.evaluate(([x, y, r]) => {
  const c = document.getElementById('live'); const k = c.width / c.clientWidth;
  const d = c.getContext('2d').getImageData(Math.round((x - r) * k), Math.round((y - r) * k), Math.round(2 * r * k), Math.round(2 * r * k)).data;
  let max = 0;
  for (let i = 3; i < d.length; i += 4) max = Math.max(max, d[i]);
  return max;
}, [x, y, r]);
const [gx, gy] = screen(boxes[0].x, boxes[0].y + boxes[0].h / 2);
await p.mouse.move(gx, gy); await p.mouse.down(); await sleep(100);
for (let i = 1; i <= 30; i++) { await p.mouse.move(gx, gy + 3 * i); await sleep(16); }
await sleep(100);
// its right edge: a selection rectangle drawn from the press point, had nothing been held, would not reach it
ok('the dragged shape follows the pointer', (await live(gx + boxes[0].w * at.k, gy + 90, 4)) > 0);
await p.mouse.up();

ok('no page errors', errs.length === 0, errs.slice(0, 3).join(' | '));
for (const r of res) console.log(r);
await browser.close();
process.exit(res.some(r => r.startsWith('FAIL')) ? 1 : 0);
