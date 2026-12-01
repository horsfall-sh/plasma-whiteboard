// the pen lag meter against a local relay. In headless Chromium: without `?lag=1` nothing of it
// shows; with it the readout times a mouse's strokes and then the pen's, lets the pen draw
// through it, stays as it is while a stroke is drawn, copies its numbers, and keeps its flag on
// the address (and off the links to share) when the board is shared. In headless Firefox, which
// has a font to set it in: the full readout fits the window, clear of every other control.
import { createRequire } from 'module';
const { chromium, firefox } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const errs = [];
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

function watch(page, tag) {
  page.on('console', m => { if (m.type() === 'error' || m.type() === 'warning') errs.push(`${tag} console.${m.type()}: ${m.text()}`); });
  page.on('pageerror', e => errs.push(`${tag} pageerror: ${e.message}`));
}
// (the page's Content-Security-Policy refuses waitForFunction, so the waits are for selectors)
const open = async (page, path, ready = 'body.local.edit') => {
  await page.goto(BASE + path);
  await page.waitForSelector(ready, { state: 'attached', timeout: 8000 }).catch(() => {});
  await sleep(500);
};
// The readout as a person would find it: shown or not, its text, and its button's word.
const lag = (page) => page.evaluate(() => {
  const e = document.getElementById('lag'); const s = getComputedStyle(e);
  return {
    shown: !e.hidden && s.display !== 'none', opacity: s.opacity, through: s.pointerEvents,
    text: document.getElementById('lagText').textContent, copy: document.getElementById('lagCopy').textContent,
    drawing: document.body.classList.contains('drawing'),
  };
});
const head = (t) => t.split('\n')[0];
// One row of the readout: its middle value and its worst, or null when the row is not there.
const row = (t, label) => {
  const l = t.split('\n').find(l => l.startsWith(label));
  const m = /(-|[\d.]+) \((-|[\d.]+)\)$/.exec(l || '');
  return m ? [Number(m[1]), Number(m[2])] : null;
};
// How opaque one canvas is around a point of the page: 0 means nothing is drawn there.
const at = (page, id, x, y, r = 2) => page.evaluate(([id, x, y, r]) => {
  const c = document.getElementById(id); const b = c.getBoundingClientRect();
  const cx = Math.round((x - b.left) * c.width / b.width); const cy = Math.round((y - b.top) * c.height / b.height);
  const d = c.getContext('2d').getImageData(cx - r, cy - r, 2 * r + 1, 2 * r + 1).data;
  let m = 0;
  for (let i = 3; i < d.length; i += 4) m = Math.max(m, d[i]);
  return m;
}, [id, x, y, r]);
const box = (page, sel) => page.locator(sel).boundingBox();
const apart = (a, b) => !a || !b || a.x + a.width <= b.x || b.x + b.width <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y;

// A stroke by mouse, slow enough for frames to come between its events: a stroke that is over
// before its first frame draws no ink until it ends, and the meter leaves it out.
async function stroke(page, x0, y0, x1, y1, during = async () => {}) {
  await page.mouse.move(x0, y0); await page.mouse.down(); await sleep(60);
  for (let i = 1; i <= 6; i++) {
    await page.mouse.move(x0 + (x1 - x0) * i / 6, y0 + (y1 - y0) * i / 6); await sleep(30);
    if (i === 3) await during();
  }
  await page.mouse.up(); await sleep(200);
}
// The same stroke by pen. Chromium's pen is a mouse event whose pointer type says pen.
async function penStroke(cdp, x0, y0, x1, y1) {
  const o = (x, y) => ({ x: Math.round(x), y: Math.round(y), pointerType: 'pen' });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...o(x0, y0) });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', button: 'left', buttons: 1, clickCount: 1, ...o(x0, y0) });
  await sleep(60);
  for (let i = 1; i <= 6; i++) {
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', button: 'left', buttons: 1, ...o(x0 + (x1 - x0) * i / 6, y0 + (y1 - y0) * i / 6) });
    await sleep(30);
  }
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', button: 'left', buttons: 0, clickCount: 1, ...o(x1, y1) });
  await sleep(200);
}

const browser = await chromium.launch();
try {
  // ---- without the flag: nothing of the meter shows ----
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const a = await ctx.newPage(); watch(a, 'plain');
  await open(a, '/');
  let l = await lag(a);
  ok('without ?lag=1 the readout is not shown', !l.shown && l.text === '', JSON.stringify(l));
  await stroke(a, 300, 400, 640, 400);
  l = await lag(a);
  ok('a stroke draws as ever, and still nothing shows', (await at(a, 'ink', 450, 400)) > 0 && !l.shown && l.text === '', `${await at(a, 'ink', 450, 400)} ${JSON.stringify(l)}`);
  for (const q of ['?lag=0', '?lag=11', '?nolag=1', '?lag']) {
    await open(a, '/' + q);
    l = await lag(a);
    ok(`${q} is not the flag`, !l.shown && l.text === '', JSON.stringify(l));
  }
  await a.close();

  // ---- with it ----
  await ctx.grantPermissions(['clipboard-read', 'clipboard-write']);
  const p = await ctx.newPage(); watch(p, 'lag');
  await open(p, '/?lag=1');
  l = await lag(p);
  ok('?lag=1 shows the readout, asking for strokes', l.shown && l.text === 'pen lag · draw a few strokes with the pen\ncoalesced yes · predicted yes · dpr 1', JSON.stringify(l));
  ok('the pen goes through it, and only its button takes a tap', l.through === 'none' && (await p.evaluate(() => getComputedStyle(document.getElementById('lagCopy')).pointerEvents)) === 'auto', l.through);

  await stroke(p, 300, 300, 640, 300);
  l = await lag(p);
  const [got, ink, next, move1, frames] = ['page got the pen-down', 'first ink drawn', 'frame after that', 'first move arrived', 'frames apart'].map(k => row(l.text, k));
  ok('a mouse stroke is timed: the readout says so, and that no pen has drawn', head(l.text) === 'pen lag · 1 stroke, none by pen' && l.text.split('\n').length === 15, l.text.replace(/\n/g, ' | '));
  ok('its steps come in order and in a believable time',
    !!got && !!ink && !!next && !!move1 && !!frames
    && got[0] >= 0 && got[0] < 100 && ink[0] >= got[0] && ink[0] < 250 && next[0] >= ink[0] && next[0] < 400 && move1[0] >= 30 && move1[0] < 400
    && frames[0] > 1 && frames[0] < 100,
    JSON.stringify({ got, ink, next, move1, frames }));
  ok('it counts from the touch\'s own time stamp', l.text.split('\n')[1] === 'ms after the touch was stamped: median (worst)', l.text.split('\n')[1]);

  // the readout is written between strokes, never during one, and it does not fade with the bar
  const before = l.text;
  let mid = null;
  await stroke(p, 300, 340, 640, 340, async () => { mid = await lag(p); });
  l = await lag(p);
  ok('while a stroke is drawn the readout stays as it was, at full strength', !!mid && mid.drawing && mid.text === before && mid.opacity === '1' && mid.shown, JSON.stringify(mid && { drawing: mid.drawing, same: mid.text === before, opacity: mid.opacity }));
  ok('and it is written when the stroke ends', head(l.text) === 'pen lag · 2 strokes, none by pen' && !l.drawing, head(l.text));

  // the pen: its strokes are summed up on their own
  const cdp = await ctx.newCDPSession(p);
  await penStroke(cdp, 700, 300, 1000, 300);
  await penStroke(cdp, 700, 340, 1000, 340);
  l = await lag(p);
  ok('once the pen has drawn, the readout is of the pen\'s strokes alone', head(l.text) === 'pen lag · 2 pen strokes' && (await at(p, 'ink', 850, 300)) > 0 && (await at(p, 'ink', 850, 340)) > 0, head(l.text));

  // straight through the readout, from edge to edge just under its top
  const lb = await box(p, '#lag');
  const [cx, cy] = [lb.x + lb.width / 2, lb.y + 3];
  const hit = await p.evaluate(([x, y]) => document.elementFromPoint(x, y).id, [cx, cy]);
  ok('nothing is drawn under the readout yet, and a touch there lands on the board', (await at(p, 'ink', cx, cy)) === 0 && hit === 'live', `${await at(p, 'ink', cx, cy)} ${hit}`);
  await penStroke(cdp, lb.x + 4, cy, lb.x + lb.width - 4, cy);
  l = await lag(p);
  ok('a pen stroke across the readout draws under it and is timed like any other', (await at(p, 'ink', cx, cy)) > 0 && head(l.text) === 'pen lag · 3 pen strokes', `${await at(p, 'ink', cx, cy)} ${head(l.text)} ${JSON.stringify(lb)}`);

  // Copy
  await p.click('#lagCopy'); await sleep(300);
  l = await lag(p);
  const clip = await p.evaluate(() => navigator.clipboard.readText());
  const lines = clip.split('\n');
  const rows = lines.filter(x => /^\d+ (pen|mouse|touch) \d+,\d+ /.test(x));
  ok('Copy puts the readout and a line for each stroke on the clipboard',
    l.copy === 'Copied' && clip.startsWith(l.text + '\n\n') && rows.length === 5 && rows.filter(x => / pen /.test(x)).length === 3
    && rows.every(x => x.split(' ').length === 21) && lines.includes('n kind x,y age handled ink next move1 px n1 gap1 line moves samples span ageMed ageMax frMed frMax frEarly len')
    && /^window 1200x800 · kept 5 of 5 · no ink before the pen lifted: \d+$/.test(lines[lines.length - 1]),
    `${l.copy} | ${lines.slice(15).join(' | ')}`);
  ok('a tap on Copy is not a stroke', head(l.text) === 'pen lag · 3 pen strokes' && !l.drawing, head(l.text));
  await sleep(1500);
  ok('and the button says Copy again', (await lag(p)).copy === 'Copy', (await lag(p)).copy);

  // sharing: the flag stays on the address, and is on neither link
  const kept = (await lag(p)).text;
  await p.click('#shareBtn'); await sleep(300);
  await p.click('#shareNow'); await sleep(300);
  await p.click('#shareGo');
  await p.waitForURL(/\/b\//, { timeout: 8000 }).catch(() => {});
  await p.waitForSelector('#status.ok', { timeout: 8000 }).catch(() => {});
  await sleep(300);
  const u = new URL(p.url());
  l = await lag(p);
  ok('sharing the board keeps ?lag=1 on its address, and the readout with its strokes', /^\/b\/[^/]+$/.test(u.pathname) && u.search === '?lag=1' && l.shown && l.text === kept, `${u.pathname.replace(/[^/]+$/, 'KEY')}${u.search} ${head(l.text)}`);
  const links = await p.evaluate(() => ['editLink', 'viewLink'].map(i => document.getElementById(i).value));
  ok('the links to share carry no flag', links.length === 2 && links[0] === u.origin + u.pathname && links.every(v => /\/b\/[^/?#]+$/.test(v)), links.map(v => v.replace(/\/b\/.*$/, '/b/KEY' + (/[?#]/.test(v) ? '?…' : ''))).join(' '));
  await p.keyboard.press('Escape'); await sleep(200);
  await p.mouse.click(900, 600); await sleep(300);   // (puts the share panel away if Esc did not)
  l = await lag(p);
  const n0 = head(l.text);
  await penStroke(cdp, 700, 380, 1000, 380);
  l = await lag(p);
  ok('a stroke on the shared board is timed too', /^pen lag · \d+ pen strokes$/.test(head(l.text)) && head(l.text) !== n0 && (await at(p, 'ink', 850, 380)) > 0, `${n0} -> ${head(l.text)}`);

  // the board's own address, opened afresh with the flag and without it
  await open(p, u.pathname + '?lag=1', '#status.ok');
  l = await lag(p);
  ok('the board opened with ?lag=1 starts a readout of its own', l.shown && head(l.text) === 'pen lag · draw a few strokes with the pen' && new URL(p.url()).search === '?lag=1', head(l.text));
  await open(p, u.pathname, '#status.ok');
  l = await lag(p);
  ok('and opened without it shows none', !l.shown && l.text === '' && (await at(p, 'ink', 850, 380)) > 0, JSON.stringify(l));
} catch (e) {
  errs.push('harness: ' + e.stack);
} finally {
  await browser.close();
}

// Firefox: Chromium here has no font, and gives the readout's text no size. Set in type, on a
// tablet's window held either way and on a narrow one, the full readout fits. Where there is no
// Firefox this half fails as one harness error, and the results above are still printed.
let fox;
try {
  fox = await firefox.launch();
  for (const [name, vp] of [['wide', { width: 1180, height: 740 }], ['tall', { width: 820, height: 1100 }], ['narrow', { width: 400, height: 760 }]]) {
    const ctx = await fox.newContext({ viewport: vp });
    const p = await ctx.newPage(); watch(p, 'F ' + name);
    await open(p, '/?lag=1');
    await stroke(p, 150, 250, 350, 250);
    const l = await lag(p);
    const [lb, tb] = [await box(p, '#lag'), await box(p, '#lagText')];
    const over = [];
    for (const sel of ['#bar', '#pgL', '#pgR', '#nav', '#status', '#who']) if (!apart(lb, await box(p, sel))) over.push(sel);
    const inside = !!lb && lb.x >= 0 && lb.y >= 0 && lb.x + lb.width <= vp.width && lb.y + lb.height <= vp.height;
    ok(`on a ${name} window the full readout is set in type, inside the window and clear of every other control`,
      head(l.text) === 'pen lag · 1 stroke, none by pen' && !!tb && tb.height > 150 && inside && over.length === 0,
      `${head(l.text)} ${JSON.stringify(lb && [lb.x, lb.y, lb.width, lb.height].map(Math.round))} text ${tb && Math.round(tb.height)} high, over [${over}]`);
    await ctx.close();
  }
} catch (e) {
  errs.push('harness (firefox): ' + e.stack);
} finally {
  await fox?.close();
}
console.log(res.join('\n'));
// Browser noise, not the page: the readback warning comes from the pixel reads above, the rest
// from headless Chromium's software WebGL.
const noise = /favicon|willReadFrequently|fallback to software WebGL|GPU stall due to ReadPixels/;
const real = errs.filter(e => !noise.test(e));
console.log(`console/page errors: ${real.length}`);
for (const e of real.slice(0, 20)) console.log('  ' + e.slice(0, 300));
process.exit(res.some(r => r.startsWith('FAIL')) || real.length ? 1 : 0);
