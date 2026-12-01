// an arrow's anchors in headless Chromium against a local relay: a shape's corners as well as its
// side middles. The dots show the moment the Line tool comes near a shape, dragging or not, and
// a corner lights the moment an end is within its reach. The drawn end then glides onto the
// anchor with no further pointer move. An end dropped by a corner, or started by one, is stored
// on it, follows its shape, and is drawn there again after a reload. The dots and the ghost of a
// line being drawn are read from the overlay canvas, the finished lines from the diagram's.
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

// Whether anything is painted on a canvas within 3 px of a point of the page.
const ink = (page, id, [x, y]) => page.evaluate(([id, x, y]) => {
  const c = document.getElementById(id); const q = c.getBoundingClientRect();
  const sx = c.width / q.width; const sy = c.height / q.height;
  const d = c.getContext('2d').getImageData(Math.round((x - 3 - q.left) * sx), Math.round((y - 3 - q.top) * sy), Math.round(6 * sx), Math.round(6 * sy)).data;
  for (let i = 3; i < d.length; i += 4) if (d[i] > 40) return true;
  return false;
}, [id, x, y]);

// What the overlay shows at each of some points of the page, all read in one go: 'plain' is the
// white middle of an anchor dot, 'lit' the blue middle of the one the end is on, 'none' bare
// canvas; anything else comes back as its colour.
const dots = (page, pts) => page.evaluate((pts) => {
  const c = document.getElementById('live'); const q = c.getBoundingClientRect();
  const sx = c.width / q.width; const sy = c.height / q.height;
  const g = c.getContext('2d');
  return pts.map(([x, y]) => {
    const [r, gr, b, a] = g.getImageData(Math.round((x - q.left) * sx), Math.round((y - q.top) * sy), 1, 1).data;
    if (a < 40) return 'none';
    if (a > 200 && r > 235 && gr > 235 && b > 235) return 'plain';
    if (a > 200 && r < 90 && gr > 90 && gr < 160 && b > 215) return 'lit';
    return `rgba(${r},${gr},${b},${a})`;
  });
}, pts);
const all = (d, what) => d.length > 0 && d.every(v => v === what);
const told = (d) => `(${d.join(' ')})`;

async function drag(page, x0, y0, x1, y1) {
  await page.mouse.move(x0, y0); await page.mouse.down();
  for (let i = 1; i <= 20; i++) await page.mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20);
  await page.mouse.up();
  await sleep(250);
}
const pick = async (page, btn, item) => { await page.click(btn); await page.click(item); await sleep(100); };
const stored = (page) => page.evaluate(() => localStorage.getItem('wb.local') || '');
const items = (s) => { try { return JSON.parse(s).a || []; } catch { return []; } };
const along = (a, b, k) => [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];

const browser = await chromium.launch();
try {
  // wide enough for the whole toolbar on one row
  const ctx = await browser.newContext({ viewport: { width: 1400, height: 800 } });
  const p = await ctx.newPage(); watch(p, 'A');
  await boot(p);
  ok('the private board boots', await p.evaluate(() => document.body.classList.contains('local') && document.body.classList.contains('edit')));

  // One square, from 560,200 to 720,360. Its anchors are the four corners and the four side
  // middles; a quarter of the way along a side there is none until the end has rested there.
  const corners = [[560, 200], [720, 200], [720, 360], [560, 360]];
  const middles = [[640, 200], [720, 280], [640, 360], [560, 280]];
  const between = [[600, 200], [720, 240], [680, 360], [560, 320]];
  const eight = [...corners, ...middles];
  const far = [430, 470];    // more than 24 px from the square: out of its reach
  const near = [545, 240];   // 15 px left of it, and 43 px from its nearest anchors
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=rect]');
  await drag(p, 560, 200, 720, 360);
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=line]');
  await pick(p, '#headBtn', '#headMenu [data-head=none]');   // plain lines: no arrowhead in the pixels read below

  // ---- the Line tool with no button down ----
  await p.mouse.move(...far);
  let d = await dots(p, eight);
  ok('away from a shape the Line tool shows no anchors', all(d, 'none'), told(d));
  await p.mouse.move(...near);   // one move, and the overlay is read with no wait
  d = await dots(p, [...eight, ...between]);
  ok('one move near a shape shows its four corners at once', all(d.slice(0, 4), 'plain'), told(d.slice(0, 4)));
  ok('and its four side middles', all(d.slice(4, 8), 'plain'), told(d.slice(4, 8)));
  ok('and nothing between them', all(d.slice(8), 'none'), told(d.slice(8)));
  await p.mouse.move(...far);
  d = await dots(p, eight);
  ok('moving away takes the dots off', all(d, 'none'), told(d));

  // ---- an end dragged toward the square ----
  const s1 = [380, 540];
  await p.mouse.move(...s1); await p.mouse.down();
  for (let i = 1; i <= 5; i++) await p.mouse.move(...along(s1, far, i / 5));
  d = await dots(p, eight);
  ok('a dragged end out of reach of the square shows no anchors', all(d, 'none'), told(d));
  ok('and the ghost of its line is drawn', await ink(p, 'live', along(s1, far, 0.5)));
  await p.mouse.move(...near);   // one move again
  d = await dots(p, [...eight, ...between]);
  ok('dragged near the square in one move, its four corners show at once', all(d.slice(0, 4), 'plain'), told(d.slice(0, 4)));
  ok('and its four side middles', all(d.slice(4, 8), 'plain'), told(d.slice(4, 8)));
  ok('and nothing between them', all(d.slice(8), 'none'), told(d.slice(8)));
  await p.mouse.move(726, 194);   // one move to 8.5 px outside the top right corner
  d = await dots(p, eight);
  ok('one move to within reach of a corner lights that corner at once', d[1] === 'lit', told(d));
  ok('and the other seven stay plain', all(d.filter((_, i) => i !== 1), 'plain'), told(d));
  await p.mouse.up();
  await sleep(250);
  d = await dots(p, eight);
  ok('the dots go when the line is dropped', all(d, 'none'), told(d));

  // ---- the drawn end glides onto the anchor by itself ----
  // From s the end is dragged to p1, out of the square's reach, and then in ONE move to p2,
  // inside the square, whose nearest anchor is the top left corner q. The end is on q at once;
  // the drawn end gets there over the next frames, with no pointer move to bring them.
  const s = [300, 520]; const p1 = [480, 360]; const p2 = [590, 225]; const q = [560, 200];
  const toP1 = along(s, p1, 0.85); const toQ = along(s, q, 0.85);
  await p.mouse.move(...s); await p.mouse.down();
  for (let i = 1; i <= 10; i++) await p.mouse.move(...along(s, p1, i / 10));
  ok('a free end is drawn where the pointer is', await ink(p, 'live', toP1) && !(await ink(p, 'live', toQ)));
  await p.mouse.move(...p2);
  await sleep(300);
  ok('after one move into the square and no other, the drawn end has reached the nearest corner', await ink(p, 'live', toQ));
  ok('and has left the place the pointer came from', !(await ink(p, 'live', toP1)));
  d = await dots(p, eight);
  ok('that corner is lit and the other seven are plain', d[0] === 'lit' && all(d.slice(1), 'plain'), told(d));
  await p.mouse.up();
  await sleep(250);

  // ---- from a corner of one square to a corner of another ----
  // A second square from 300,200 to 460,360. The line is pressed 8.5 px outside its bottom right
  // corner and dropped 8.5 px outside the first square's bottom left corner, 6 px below both.
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=rect]');
  await drag(p, 300, 200, 460, 360);
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=line]');
  await drag(p, 466, 366, 554, 366);
  const gap = [510, 360];   // half way between the two corners
  ok('a line pressed by one corner and dropped by another is drawn from corner to corner', await ink(p, 'base', gap));
  ok('and not where the pointer went, 6 px lower', !(await p.evaluate(() => {
    const c = document.getElementById('base'); const r = c.getBoundingClientRect();
    const d = c.getContext('2d').getImageData(Math.round((500 - r.left) * c.width / r.width), Math.round((365 - r.top) * c.height / r.height), Math.round(20 * c.width / r.width), Math.round(3 * c.height / r.height)).data;
    for (let i = 3; i < d.length; i += 4) if (d[i] > 40) return true;
    return false;
  })));

  await sleep(SAVE);
  const a = items(await stored(p));
  const boxes = a.filter(i => i.sh && i.sh.k === 'rect').sort((m, n) => m.pts[0] - n.pts[0]);
  const lines = a.filter(i => i.sh && i.sh.k === 'line');
  ok('the two squares and the three lines are stored', boxes.length === 2 && lines.length === 3, `(${boxes.length} squares, ${lines.length} lines)`);
  if (boxes.length === 2 && lines.length === 3) {
    const [left, right] = boxes;
    const [byCorner, inside, joined] = lines;
    const on = (e, box, side) => !!e && e.n === box.sh.n && e.s === side && e.t === 0;
    const at = (l, end, x, y) => Math.abs(l.pts[3 * end] - x) < 2e-5 && Math.abs(l.pts[3 * end + 1] - y) < 2e-5;
    const say = (l) => `(${JSON.stringify(l.sh)} ${l.pts.join(',')})`;
    ok('the end dropped by the top right corner is stored on it, as the start of the right side', !byCorner.sh.a && on(byCorner.sh.b, right, 1) && at(byCorner, 1, right.pts[3], right.pts[1]), say(byCorner));
    ok('the end dropped inside the square is stored on its nearest anchor, the top left corner', !inside.sh.a && on(inside.sh.b, right, 0) && at(inside, 1, right.pts[0], right.pts[1]), say(inside));
    ok('the line pressed by a corner starts on that corner', on(joined.sh.a, left, 2) && at(joined, 0, left.pts[3], left.pts[4]), say(joined));
    ok('and ends on the corner it was dropped by', on(joined.sh.b, right, 3) && at(joined, 1, right.pts[0], right.pts[4]), say(joined));
  }

  // ---- the end stays on its corner ----
  // The first square is moved 60 px down; the line then runs from 460,360 to 560,420.
  await pick(p, '#shapeBtn', '#shapeMenu [data-shape=rect]');
  await drag(p, 640, 280, 640, 340);
  const moved = [510, 390];
  ok('moving a square takes the line with its corner', await ink(p, 'base', moved) && !(await ink(p, 'base', gap)));
  await sleep(SAVE);
  await boot(p);
  ok('after a reload the line is still on both corners', await ink(p, 'base', moved) && !(await ink(p, 'base', gap)));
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
