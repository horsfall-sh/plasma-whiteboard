// the select tool's Delete in headless Chromium against a local relay: the button is on the
// toolbar with the select tool only, and is off until something is selected; a pen tap, which
// always rolls a little, picks one item and moves nothing; Delete takes just that item, one
// arrow of several included; and a pen drag still moves what it starts on by the whole distance.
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
  // which pointer went down, and on what: the board's canvas or a toolbar button
  await page.evaluate(() => {
    window.__ptr = [];
    document.addEventListener('pointerdown', (e) => {
      const b = e.target.closest('#bar button');
      window.__ptr.push(e.pointerType + ':' + (b ? b.id : e.target.id));
    }, true);
  });
};
const heard = (page) => page.evaluate(() => window.__ptr.splice(0).join(' '));

// The box of what is drawn on one canvas inside a rectangle of the page, in page px, or null
// when nothing is. The diagram (shapes, arrows) is on #base, handwriting on #ink, and the
// selection's frame on #live.
const box = (page, id, x0, y0, x1, y1) => page.evaluate(([id, x0, y0, x1, y1]) => {
  const c = document.getElementById(id); const q = c.getBoundingClientRect();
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
}, [id, x0, y0, x1, y1]);
const same = (a, b) => !!a && !!b && a.l === b.l && a.t === b.t && a.r === b.r && a.b === b.b;
// b is a moved by (dx, dy), to within tol px on every side
const moved = (a, b, dx, dy, tol = 1) => !!a && !!b && [b.l - a.l - dx, b.r - a.r - dx, b.t - a.t - dy, b.b - a.b - dy].every(v => Math.abs(v) <= tol);
const show = (a) => a ? `${a.l},${a.t}..${a.r},${a.b}` : 'nothing';

async function drag(page, x0, y0, x1, y1) {
  await page.mouse.move(x0, y0); await page.mouse.down();
  for (let i = 1; i <= 20; i++) await page.mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20);
  await page.mouse.up();
}
const middle = async (page, sel) => { const b = await page.locator(sel).boundingBox(); return { x: Math.round(b.x + b.width / 2), y: Math.round(b.y + b.height / 2) }; };
// a plain mouse click where a button is, whatever state the button says it is in
const press = async (page, sel) => { const m = await middle(page, sel); await page.mouse.click(m.x, m.y); await sleep(150); };

// a pen, through CDP
function pen(cdp, page) {
  const ev = (type, x, y, more = {}) => cdp.send('Input.dispatchMouseEvent', { type, ...more, x: Math.round(x), y: Math.round(y), pointerType: 'pen' });
  const stroke = async (x0, y0, x1, y1, steps) => {
    await ev('mouseMoved', x0, y0);
    await ev('mousePressed', x0, y0, { button: 'left', buttons: 1, clickCount: 1 });
    for (let i = 1; i <= steps; i++) await ev('mouseMoved', x0 + (x1 - x0) * i / steps, y0 + (y1 - y0) * i / steps, { button: 'left', buttons: 1 });
    await ev('mouseReleased', x1, y1, { button: 'left', buttons: 0, clickCount: 1 });
    await sleep(200);
  };
  return {
    // no tap lands and lifts on one point: this one rolls 3 px across and 1 px down
    tap: (x, y) => stroke(x, y, x + 3, y + 1, 1),
    drag: (x0, y0, x1, y1) => stroke(x0, y0, x1, y1, 8),
    on: async (sel) => { const m = await middle(page, sel); await stroke(m.x, m.y, m.x, m.y, 0); },
  };
}

const del = (page) => page.evaluate(() => {
  const b = document.getElementById('delBtn');
  return { shown: b.getClientRects().length > 0, off: b.getAttribute('aria-disabled'), title: b.getAttribute('title'), label: b.getAttribute('aria-label') };
});
const OFF = 'Delete: select something first';
const ON = 'Delete the selection (Delete key)';
const isOff = (d) => d.shown && d.off === 'true' && d.title === OFF && d.label === OFF;
const isOn = (d) => d.shown && d.off === 'false' && d.title === ON && d.label === ON;

const stored = (page) => page.evaluate(() => localStorage.getItem('wb.local') || '');
const items = (s) => { try { return JSON.parse(s).a || []; } catch { return []; } };
const ids = (s) => items(s).map(i => i.id);
const arrows = (s) => items(s).filter(i => i.sh);
// handwriting from the top of the board down (pts is x, y, pressure, and so on)
const hand = (s) => items(s).filter(i => !i.sh).sort((a, b) => a.pts[1] - b.pts[1]);

// The drawing, in page px, all of it below the toolbar (two rows deep at most): three lines of
// handwriting and under them three arrows, each from x = 300 to x = 640.
const X0 = 300; const X1 = 640; const MID = 450;
const HW = [200, 260, 320];   // on #ink
const AR = [420, 480, 540];   // on #base
const band = (y) => [250, y - 20, 760, y + 20];   // around one of them, and clear of the next
// which of the six are drawn where they were put
const there = async (page) => {
  let s = '';
  for (const y of HW) s += (await box(page, 'ink', ...band(y))) ? '1' : '0';
  for (const y of AR) s += (await box(page, 'base', ...band(y))) ? '1' : '0';
  return s;
};

const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const p = await ctx.newPage(); watch(p, 'A');
  await boot(p);
  ok('the private board boots', await p.evaluate(() => document.body.classList.contains('local') && document.body.classList.contains('edit')));
  const P = pen(await ctx.newCDPSession(p), p);

  // drawn with a mouse
  await p.click('#penBtn');
  for (const y of HW) { await drag(p, X0, y, X1, y); await sleep(200); }
  for (const y of AR) {
    await p.click('#shapeBtn'); await p.click('#shapeMenu [data-shape=line]');
    await drag(p, X0, y, X1, y); await sleep(200);
  }
  await sleep(SAVE);
  const s0 = await stored(p);
  ok('three lines of handwriting and three arrows are on the board', hand(s0).length === 3 && arrows(s0).length === 3 && (await there(p)) === '111111', `(${hand(s0).length} + ${arrows(s0).length}, drawn ${await there(p)})`);
  const second = (hand(s0)[1] || {}).id;

  // Delete belongs to the select tool
  ok('Delete is not on the toolbar with the shape tool', !(await del(p)).shown);
  await p.click('#penBtn');
  ok('nor with the pen', !(await del(p)).shown);
  await p.click('#selectBtn'); await sleep(100);
  let d = await del(p);
  ok('with the select tool it is there, and off while nothing is selected', isOff(d), JSON.stringify(d));
  const g = await p.locator('#groupBtn').boundingBox(); const b = await p.locator('#delBtn').boundingBox();
  ok('it sits right after Group, at the same size', !!g && !!b && b.y === g.y && b.width === g.width && b.height === g.height && Math.abs(b.x - g.x - g.width - 4) < 0.5, `(Group ${g && g.x},${g && g.y}; Delete ${b && b.x},${b && b.y})`);
  await press(p, '#delBtn');
  ok('a click on it while it is off deletes nothing', (await there(p)) === '111111');

  // a pen tap picks one item, and its roll moves nothing
  const before = await box(p, 'ink', ...band(HW[1]));
  await heard(p);
  await P.tap(MID, HW[1]);
  let h = await heard(p);
  ok('the board hears a pen', h === 'pen:live', `(${h})`);
  d = await del(p);
  ok('a pen tap on one line of handwriting turns Delete on', isOn(d), JSON.stringify(d));
  ok('the frame is around that line and no other', !!(await box(p, 'live', ...band(HW[1]))) && !(await box(p, 'live', ...band(HW[0]))) && !(await box(p, 'live', ...band(HW[2]))));
  let after = await box(p, 'ink', ...band(HW[1]));
  ok('the tap rolled 3 px and the line stayed where it was', same(before, after), `(${show(before)} then ${show(after)})`);
  await sleep(SAVE);
  ok('and the saved board is as it was', (await stored(p)) === s0);

  // Delete takes that one and nothing else
  await P.on('#delBtn');
  h = await heard(p);
  ok('the toolbar hears the pen too', h === 'pen:delBtn', `(${h})`);
  let now = await there(p);
  ok('a pen tap on Delete removes that line and nothing else', now === '101111', `(drawn ${now})`);
  d = await del(p);
  ok('Delete is off again and no frame is left', isOff(d) && !(await box(p, 'live', 250, 150, 760, 640)), JSON.stringify(d));
  await sleep(SAVE);
  const s1 = await stored(p);
  ok('the saved board lost that one item and kept the other five', ids(s1).length === 5 && !!second && !ids(s1).includes(second) && ids(s1).every(i => ids(s0).includes(i)), `(${ids(s1).length} items)`);
  await press(p, '#undo');
  now = await there(p);
  ok('Undo brings it back, selected by nobody', now === '111111' && isOff(await del(p)), `(drawn ${now})`);

  // one arrow of several
  await P.tap(MID, AR[1]);
  ok('a pen tap on one arrow turns Delete on, with the frame around that arrow', isOn(await del(p)) && !!(await box(p, 'live', ...band(AR[1]))) && !(await box(p, 'live', ...band(AR[0]))) && !(await box(p, 'live', ...band(AR[2]))));
  await P.on('#delBtn');
  now = await there(p);
  ok('Delete takes just that arrow', now === '111101', `(drawn ${now})`);
  await sleep(SAVE);
  const s2 = await stored(p);
  ok('the saved board keeps the other two arrows and all the handwriting', arrows(s2).length === 2 && arrows(s2).every(i => ids(s0).includes(i.id)) && hand(s2).length === 3, `(${hand(s2).length} + ${arrows(s2).length})`);
  await P.tap(MID, AR[0]);
  await p.keyboard.press('Delete'); await sleep(200);
  now = await there(p);
  ok('the Delete key does what the button does', now === '111001' && isOff(await del(p)), `(drawn ${now})`);

  // a pen drag still moves what it starts on, by the whole distance: the tap's slop is not
  // taken off the drag
  const INK = [250, 290, 760, 400]; const DIAGRAM = [250, 500, 760, 640];
  let a0 = await box(p, 'ink', ...INK);
  await P.drag(MID, HW[2], MID, HW[2] + 50);
  let a1 = await box(p, 'ink', ...INK);
  ok('a pen drag moves a line of handwriting by all of its 50 px', moved(a0, a1, 0, 50), `(${show(a0)} then ${show(a1)})`);
  ok('and leaves it selected', isOn(await del(p)));
  a0 = await box(p, 'base', ...DIAGRAM);
  await P.drag(MID, AR[2], MID + 60, AR[2] + 40);
  a1 = await box(p, 'base', ...DIAGRAM);
  ok('a pen drag moves an arrow by all of it, 60 px across and 40 px down', moved(a0, a1, 60, 40), `(${show(a0)} then ${show(a1)})`);

  // a mouse has no slop, so its smallest drag moves as it always did
  a0 = await box(p, 'ink', ...band(HW[0]));
  await p.mouse.move(MID, HW[0]); await p.mouse.down();
  for (const i of [1, 2, 3]) await p.mouse.move(MID, HW[0] + i);
  await p.mouse.up(); await sleep(200);
  a1 = await box(p, 'ink', ...band(HW[0]));
  ok('a mouse that drags 3 px still moves the line 3 px', moved(a0, a1, 0, 3, 0.5), `(${show(a0)} then ${show(a1)})`);

  // leaving the tool
  await p.click('#penBtn'); await sleep(100);
  ok('leaving the select tool takes Delete off the toolbar', !(await del(p)).shown);
  await p.click('#selectBtn'); await sleep(100);
  ok('and coming back finds it off, with nothing selected', isOff(await del(p)) && !(await box(p, 'live', 250, 150, 760, 640)));
  await P.on('#delBtn');
  await sleep(SAVE);
  const s3 = await stored(p);
  const left = [await box(p, 'ink', ...band(HW[0])), await box(p, 'ink', ...band(HW[1])), await box(p, 'ink', ...band(HW[2] + 50)), await box(p, 'base', ...band(AR[2] + 40))].map(x => x ? '1' : '0').join('');
  ok('where a pen tap on it deletes nothing: three lines of handwriting and one arrow are left', left === '1111' && hand(s3).length === 3 && arrows(s3).length === 1, `(drawn ${left}, saved ${hand(s3).length} + ${arrows(s3).length})`);

  // a finger, on a device where no pen has been seen: the same tap and the same button
  const ctxT = await browser.newContext({ viewport: { width: 1200, height: 800 }, hasTouch: true });
  const t = await ctxT.newPage(); watch(t, 'T');
  await boot(t);
  await t.click('#penBtn');
  for (const y of [HW[0], HW[1]]) { await drag(t, X0, y, X1, y); await sleep(200); }
  await t.click('#selectBtn'); await sleep(100);
  const touch = await ctxT.newCDPSession(t);
  const finger = async (x0, y0, x1, y1) => {
    await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: x0, y: y0 }] });
    if (x1 !== x0 || y1 !== y0) await touch.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x1, y: y1 }] });
    await sleep(60);
    await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await sleep(300);
  };
  const f0 = await box(t, 'ink', ...band(HW[0]));
  await heard(t);
  await finger(MID, HW[0], MID + 3, HW[0] + 1);
  h = await heard(t);
  const f1 = await box(t, 'ink', ...band(HW[0]));
  ok('a finger tap that rolls picks one line too, and moves nothing', h === 'touch:live' && isOn(await del(t)) && same(f0, f1), `(${h}; ${show(f0)} then ${show(f1)})`);
  const m = await middle(t, '#delBtn');
  await finger(m.x, m.y, m.x, m.y);
  h = await heard(t);
  ok('and a finger tap on Delete removes that line only', h === 'touch:delBtn' && !(await box(t, 'ink', ...band(HW[0]))) && !!(await box(t, 'ink', ...band(HW[1]))) && isOff(await del(t)), `(${h})`);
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
