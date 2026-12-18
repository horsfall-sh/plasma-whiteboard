// the shape picker's line options in headless Chromium against a local relay: line style,
// thickness and arrowheads sit right after the shape picker with nothing between, whatever the
// tool, and each opens its own menu under itself; and they do what they did before they moved.
// With Dotted, Large and green picked the Square tool draws one green dotted square that thick,
// Solid and Small draw a plain thin one beside it, and a Dashed line with both heads has both.
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const errs = [];
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const SAVE = 2300;   // the private board is saved 1.5 s after an edit

function watch(page, tag) {
  page.on('console', m => { if (m.type() === 'error' || m.type() === 'warning') errs.push(`${tag} console.${m.type()}: ${m.text()}`); });
  page.on('pageerror', e => errs.push(`${tag} pageerror: ${e.message}`));
}
const boot = async (page) => {
  await page.goto(BASE + '/');
  // (the page's Content-Security-Policy refuses waitForFunction, so the waits are for selectors)
  await page.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(500);
};

// The box of what is drawn on the diagram's canvas inside a rectangle of the page, or null.
const box = (page, x0, y0, x1, y1) => page.evaluate(([x0, y0, x1, y1]) => {
  const c = document.getElementById('base'); const q = c.getBoundingClientRect();
  const sx = c.width / q.width; const sy = c.height / q.height;
  const X = Math.round((x0 - q.left) * sx); const Y = Math.round((y0 - q.top) * sy);
  const W = Math.round((x1 - x0) * sx); const H = Math.round((y1 - y0) * sy);
  const d = c.getContext('2d').getImageData(X, Y, W, H).data;
  let l = W; let t = H; let r = -1; let b = -1;
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      if (d[4 * (y * W + x) + 3] > 40) { if (x < l) l = x; if (x > r) r = x; if (y < t) t = y; if (y > b) b = y; }
    }
  }
  return r < 0 ? null : { l: x0 + l / sx, t: y0 + t / sy, r: x0 + r / sx, b: y0 + b / sy };
}, [x0, y0, x1, y1]);

// What is drawn on the diagram's canvas in a strip of the page, read along the strip (across,
// or down when `down` is set): the lengths in px of its painted stretches, how thick its
// thickest part is, and the mean colour of its solid pixels. A solid line is one stretch as
// long as the strip, a dotted one is many short ones.
const strip = (page, x0, y0, x1, y1, down = false) => page.evaluate(([x0, y0, x1, y1, down]) => {
  const c = document.getElementById('base'); const q = c.getBoundingClientRect();
  const sx = c.width / q.width; const sy = c.height / q.height;
  const X = Math.round((x0 - q.left) * sx); const Y = Math.round((y0 - q.top) * sy);
  const W = Math.round((x1 - x0) * sx); const H = Math.round((y1 - y0) * sy);
  const d = c.getContext('2d').getImageData(X, Y, W, H).data;
  const [n, m, s, across] = down ? [H, W, sy, sx] : [W, H, sx, sy];   // n steps along the strip, m across it
  const runs = []; let run = 0; let thick = 0; const sum = [0, 0, 0]; let solid = 0;
  for (let i = 0; i < n; i++) {
    let on = 0;
    for (let j = 0; j < m; j++) {
      const k = 4 * (down ? i * W + j : j * W + i);
      if (d[k + 3] > 40) on++;
      if (d[k + 3] > 250) { sum[0] += d[k]; sum[1] += d[k + 1]; sum[2] += d[k + 2]; solid++; }
    }
    if (on > thick) thick = on;
    if (on) run++; else if (run) { runs.push(run / s); run = 0; }
  }
  if (run) runs.push(run / s);
  return { len: n / s, runs, thick: thick / across, rgb: solid ? sum.map(v => Math.round(v / solid)) : null };
}, [x0, y0, x1, y1, down]);
const told = (s) => `(${s.runs.length} stretches of ${s.runs.map(r => Math.round(r)).join(',')} px in ${s.len}, ${s.thick} px thick, rgb ${s.rgb})`;
let GREEN = ''; // set when the colour is picked: the colour menu's hue strip, read back from the button's dot
// the colour picked in the colour menu (GREEN, a hex string read back from the button's dot)
const green = (s) => !!s.rgb && !!GREEN && [1, 3, 5].every((i, k) => Math.abs(s.rgb[k] - parseInt(GREEN.slice(i, i + 2), 16)) <= 4);
// many stretches, none much longer than the line is thick: dots
const dotted = (s) => s.runs.length >= 5 && s.runs.every(r => r <= s.thick + 3);
const plain = (s) => s.runs.length === 1 && s.runs[0] >= s.len - 1;

async function drag(page, x0, y0, x1, y1) {
  await page.mouse.move(x0, y0); await page.mouse.down();
  for (let i = 1; i <= 20; i++) await page.mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20);
  await page.mouse.up();
  await sleep(250);
}

// the bar's children in the order they come in, a separator as |
const order = (page) => page.evaluate(() => [...document.getElementById('bar').children].map(e => e.classList.contains('sep') ? '|' : e.id).join(' '));
const SECTION = ['#shapeBtn', '#styleBtn', '#dashBtn', '#headBtn', '#routeBtn', '#selectBtn'];
// each of the four sits 4 px right of the one before, on one row and at one height: the gap
// between two buttons, with no separator in it
const inARow = async (page) => {
  const b = [];
  for (const s of SECTION) b.push(await page.locator(s).boundingBox());
  const good = b.every(Boolean) && b.slice(1).every((n, i) => n.y === b[0].y && n.height === b[0].height && Math.abs(n.x - b[i].x - b[i].width - 4) < 0.5);
  return { good, at: b.map(n => n ? `${n.x},${n.y}` : 'none').join(' ') };
};
// a menu and its button: is it open, does the button say so, and where is it from the button
const menu = (page, btn, id) => page.evaluate(([btn, id]) => {
  const b = document.getElementById(btn); const m = document.getElementById(id);
  const q = b.getBoundingClientRect(); const r = m.getBoundingClientRect();
  return { open: !m.hidden && m.getClientRects().length > 0, says: b.getAttribute('aria-expanded'), dx: r.left - q.left, dy: r.top - q.bottom };
}, [btn, id]);
const open = (page) => page.evaluate(() => [...document.querySelectorAll('.menu')].filter(m => !m.hidden).map(m => m.id).join(' '));
// what a menu marks as picked
const picked = (page, id) => page.evaluate((id) => [...document.querySelectorAll(`#${id} [role=menuitemradio][aria-checked=true]`)].map(b => b.dataset.shape || b.dataset.dash || b.dataset.w || b.dataset.head).filter(Boolean).join(' '), id);
const pickedW = (page) => page.evaluate(() => [...document.querySelectorAll('#dashMenu [data-lw][aria-checked=true]')].map(b => b.dataset.lw).join(' '));
const pick = async (page, btn, item) => { await page.click(btn); await page.click(item); await sleep(100); };

const stored = (page) => page.evaluate(() => localStorage.getItem('wb.local') || '');
const items = (s) => { try { return JSON.parse(s).a || []; } catch { return []; } };

const browser = await chromium.launch();
try {
  // wide enough for the whole toolbar on one row
  const ctx = await browser.newContext({ viewport: { width: 1400, height: 800 } });
  const p = await ctx.newPage(); watch(p, 'A');
  await boot(p);
  ok('the private board boots', await p.evaluate(() => document.body.classList.contains('local') && document.body.classList.contains('edit')));

  // where the line options are
  const o = await order(p);
  ok('the style, line style (with the weight), arrowheads and line route come right after the shape picker, and one separator closes the run before the eraser', o.includes('shapeBtn styleBtn dashBtn headBtn routeBtn selectBtn bucketBtn groupBtn delBtn | eraser undo'), `(${o})`);
  let row = await inARow(p);
  ok('with the pen they sit side by side after it, 4 px apart, with no separator before Select', row.good, `(${row.at})`);
  const penRow = row.at;

  // each opens its own menu, under itself
  for (const [btn, id, what] of [['dashBtn', 'dashMenu', 'line style'], ['headBtn', 'headMenu', 'arrowheads']]) {
    await p.click('#' + btn); await sleep(100);
    const m = await menu(p, btn, id); const all = await open(p);
    await p.click('#' + btn); await sleep(100);
    const shut = await menu(p, btn, id);
    ok(`the ${what} button opens its menu under itself, alone, and a second click shuts it`, m.open && m.says === 'true' && Math.abs(m.dx) < 0.5 && Math.abs(m.dy - 6) < 0.5 && all === id && !shut.open && shut.says === 'false', `(${JSON.stringify(m)}; open: ${all})`);
  }

  // dotted, large and green, then the square
  await pick(p, '#dashBtn', '#dashMenu [data-dash=dot]');
  ok('a pick shuts the line style menu and is marked in it', (await open(p)) === '' && (await picked(p, 'dashMenu')) === 'dot', `(open: ${await open(p)}; marked: ${await picked(p, 'dashMenu')})`);
  await pick(p, '#dashBtn', '#dashMenu [data-lw="0.009"]');
  ok('and so with the weight', (await open(p)) === '' && (await pickedW(p)) === '0.009', `(open: ${await open(p)}; marked: ${await pickedW(p)})`);
  // one colour button: a tap opens the dropdown, New colour shows the picker, a press on the hue strip picks (and shuts the menus); a second round presses the shade area's bright, saturated corner
  { await p.click('#colorBtn'); await sleep(150); await p.click('#newColour'); await sleep(150);
    const hb = await (await p.$('#hueStrip')).boundingBox();
    await p.mouse.click(hb.x + hb.width / 3, hb.y + hb.height / 2); await sleep(150);
    // a hue alone leaves a near-black shade black: press the shade area at its bright, saturated corner too
    await p.click('#colorBtn'); await sleep(150); await p.click('#newColour'); await sleep(150);
    const sb = await (await p.$('#shadeArea')).boundingBox();
    await p.mouse.click(sb.x + sb.width * 0.95, sb.y + sb.height * 0.05); await sleep(150);
    await p.keyboard.press('Escape'); await sleep(100);
    GREEN = await p.evaluate(() => { const m = getComputedStyle(document.getElementById('colorDot')).backgroundColor.match(/\d+/g).map(Number); return '#' + m.slice(0, 3).map((v) => v.toString(16).padStart(2, '0')).join(''); }); }
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=rect]');
  ok('the square is picked after them, and the style it found is still marked', (await p.getAttribute('#shapeBtn', 'aria-pressed')) === 'true' && (await picked(p, 'shapeMenu')) === 'rect' && (await picked(p, 'dashMenu')) === 'dot' && (await pickedW(p)) === '0.009');
  row = await inARow(p);
  ok('with the shape tool the options are where they were', row.good && row.at === penRow, `(${row.at})`);

  // square A, 160 px a side; its sides are read clear of its corners
  const A = { x0: 300, y0: 200, x1: 460, y1: 360 };
  await drag(p, A.x0, A.y0, A.x1, A.y1);
  const top = await strip(p, A.x0 + 20, A.y0 - 12, A.x1 - 20, A.y0 + 12);
  const left = await strip(p, A.x0 - 12, A.y0 + 20, A.x0 + 12, A.y1 - 20, true);
  ok('dotted, large and green draw a square whose top side is green dots', dotted(top) && green(top), told(top));
  ok('and its left side too', dotted(left) && green(left), told(left));
  ok('the dots are as thick as Large is', top.thick >= 8 && top.thick <= 11 && left.thick >= 8 && left.thick <= 11, `(${top.thick} and ${left.thick} px)`);
  ok('the square is not filled', !(await box(p, A.x0 + 20, A.y0 + 20, A.x1 - 20, A.y1 - 20)));
  await sleep(SAVE);
  let it = items(await stored(p));
  const a = it[0] || {};
  ok('it is saved as ONE item: a green dotted square', it.length === 1 && a.c === GREEN && !!a.sh && a.sh.k === 'rect' && a.sh.d === 'dot' && !a.sh.f, `(${it.length}: ${JSON.stringify(a).replace(/"pts":\[[^\]]*\]/, '"pts":[..]')})`);

  // solid and small, picked with the square still in hand: the options change the next shape
  // and leave the tool alone
  await pick(p, '#dashBtn', '#dashMenu [data-dash=solid]');
  await pick(p, '#dashBtn', '#dashMenu [data-lw="0.002"]');
  ok('picking a line style or a thickness leaves the square in hand', (await p.getAttribute('#shapeBtn', 'aria-pressed')) === 'true' && (await picked(p, 'shapeMenu')) === 'rect');
  const B = { x0: 560, y0: 200, x1: 720, y1: 360 };
  await drag(p, B.x0, B.y0, B.x1, B.y1);
  const top2 = await strip(p, B.x0 + 20, B.y0 - 12, B.x1 - 20, B.y0 + 12);
  const left2 = await strip(p, B.x0 - 12, B.y0 + 20, B.x0 + 12, B.y1 - 20, true);
  ok('solid and small draw the next square with plain thin sides, in the same green', plain(top2) && plain(left2) && top2.thick <= 3 && left2.thick <= 3 && green(top2), `${told(top2)} ${told(left2)}`);
  const again = await strip(p, A.x0 + 20, A.y0 - 12, A.x1 - 20, A.y0 + 12);
  ok('and the first square is still dotted', dotted(again) && again.runs.length === top.runs.length, told(again));
  await sleep(SAVE);
  it = items(await stored(p));
  const b = it[1] || {};
  ok('the second is saved thinner, with no line style', it.length === 2 && !!b.sh && b.sh.k === 'rect' && b.sh.d === undefined && b.c === GREEN && b.w < a.w, `(${it.length}: w ${a.w} then ${b.w}, d ${b.sh && b.sh.d})`);

  // a dashed line with a head at both ends, and one with none
  await pick(p, '#dashBtn', '#dashMenu [data-dash=dash]');
  await pick(p, '#dashBtn', '#dashMenu [data-lw="0.004"]');
  await pick(p, '#headBtn', '#headMenu [data-head=both]');
  ok('a pick shuts the arrowhead menu and is marked in it', (await open(p)) === '' && (await picked(p, 'headMenu')) === 'both', `(open: ${await open(p)}; marked: ${await picked(p, 'headMenu')})`);
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=line]');
  const C = { x0: 300, x1: 720, y: 480 };
  await drag(p, C.x0, C.y, C.x1, C.y);
  const mid = await strip(p, C.x0 + 40, C.y - 12, C.x1 - 40, C.y + 12);
  const tail = await strip(p, C.x0, C.y - 20, C.x0 + 14, C.y + 20);
  const tip = await strip(p, C.x1 - 14, C.y - 20, C.x1, C.y + 20);
  ok('dashed and medium draw a line of dashes: several stretches, each longer than a dot', mid.runs.length >= 3 && mid.runs.length < 40 && Math.max(...mid.runs) >= 3 * mid.thick && !plain(mid) && mid.thick >= 3 && mid.thick <= 5, told(mid));
  ok('with a head at each end', tail.thick >= 2 * mid.thick && tip.thick >= 2 * mid.thick, `(${tail.thick} and ${tip.thick} px deep at the ends, ${mid.thick} px along it)`);
  await pick(p, '#headBtn', '#headMenu [data-head=none]');
  const D = { x0: 300, x1: 720, y: 560 };
  await drag(p, D.x0, D.y, D.x1, D.y);
  const tail2 = await strip(p, D.x0, D.y - 20, D.x0 + 14, D.y + 20);
  const tip2 = await strip(p, D.x1 - 14, D.y - 20, D.x1, D.y + 20);
  ok('with None picked the next line has no head, and the line tool stays in hand', tail2.thick <= mid.thick + 1 && tip2.thick <= mid.thick + 1 && tail2.thick > 0 && (await picked(p, 'shapeMenu')) === 'line', `(${tail2.thick} and ${tip2.thick} px deep at the ends)`);
  await sleep(SAVE);
  it = items(await stored(p));
  const [c, d] = [it[2] || {}, it[3] || {}];
  ok('both lines are saved dashed, the first with both heads and the second with none', it.length === 4 && !!c.sh && !!d.sh && c.sh.k === 'line' && c.sh.d === 'dash' && c.sh.h === 'both' && d.sh.k === 'line' && d.sh.d === 'dash' && d.sh.h === 'none', `(${it.length}: ${JSON.stringify(c.sh)} ${JSON.stringify(d.sh)})`);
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
