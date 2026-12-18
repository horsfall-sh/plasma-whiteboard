// press and hold on the toolbar, against a local relay: holding a tool shows its options (the
// eraser's switch, bold and italic, the line style with its ripple switch) for a mouse, a
// finger and a pen, and a tap never does. Chromium for the pixels, the finger and the pen;
// Firefox for the text, which is typed for real there.
import { createRequire } from 'module';
const { chromium, firefox } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const errs = [];
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

function watch(page, tag) {
  page.on('console', m => { if (m.location().url.endsWith('/api/history')) return; /* a relay with no history answers 404 by design */ if (m.type() === 'error' || m.type() === 'warning') errs.push(`${tag} console.${m.type()}: ${m.text()}`); });
  page.on('pageerror', e => errs.push(`${tag} pageerror: ${e.message}`));
}
const boot = async (page) => {
  // (the page's Content-Security-Policy refuses waitForFunction, so the waits are for selectors)
  await page.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(600);
  await stopwatch(page);
};
// The page's own account of a hold: when a press landed on the toolbar, when a menu opened,
// and which events the toolbar saw.
const stopwatch = (page) => page.evaluate(() => {
  const t = window.__hold = { down: 0, open: 0, seen: [] };
  const bar = document.getElementById('bar');
  bar.addEventListener('pointerdown', (e) => { t.down = performance.now(); t.open = 0; t.seen.push('pointerdown:' + e.pointerType); }, true);
  for (const ev of ['contextmenu', 'click']) bar.addEventListener(ev, () => t.seen.push(ev), true);
  new MutationObserver((ms) => { for (const m of ms) if (m.target.classList.contains('menu') && !m.target.hidden && !t.open) t.open = performance.now(); })
    .observe(document.body, { subtree: true, attributes: true, attributeFilter: ['hidden'] });
});
// How long the last press rested before a menu opened (ms), or -1 when none did.
const waited = (page) => page.evaluate(() => { const t = window.__hold; return t.open ? Math.round(t.open - t.down) : -1; });
const events = (page) => page.evaluate(() => window.__hold.seen.splice(0).join(' '));
const opens = (page) => page.evaluate(() => Array.from(document.querySelectorAll('.menu')).filter(m => !m.hidden).map(m => m.id).join(','));
const tool = (page) => page.evaluate(() => Array.from(document.querySelectorAll('#bar .tools[aria-pressed=true]')).map(b => b.id).join(','));
const attr = (page, id, name) => page.evaluate(([id, name]) => document.getElementById(id).getAttribute(name), [id, name]);
const checked = (page, id) => attr(page, id, 'aria-checked');
const hop = (page) => page.evaluate(() => localStorage.getItem('wb.hop'));
const texts = (page) => page.evaluate(() => {
  try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.filter(s => typeof s.txt === 'string').map(s => ({ txt: s.txt, b: !!(s.sh && s.sh.b), i: !!(s.sh && s.sh.i) })); } catch (_) { return []; }
});
const editor = (page) => page.evaluate(() => {
  const e = document.getElementById('textEdit'); const s = getComputedStyle(e);
  return { shown: !e.hidden && s.display !== 'none', focus: document.activeElement === e, bold: Number(s.fontWeight) >= 600, italic: s.fontStyle === 'italic', value: e.value };
});
const mid = async (page, sel) => { const b = await page.locator(sel).boundingBox(); return { x: b.x + b.width / 2, y: b.y + b.height / 2, left: b.x }; };
// How opaque one canvas is around a point of the page: 0 means nothing is drawn there.
const at = (page, id, x, y, r = 2) => page.evaluate(([id, x, y, r]) => {
  const c = document.getElementById(id); const b = c.getBoundingClientRect();
  const cx = Math.round((x - b.left) * c.width / b.width); const cy = Math.round((y - b.top) * c.height / b.height);
  const d = c.getContext('2d').getImageData(cx - r, cy - r, 2 * r + 1, 2 * r + 1).data;
  let m = 0;
  for (let i = 3; i < d.length; i += 4) m = Math.max(m, d[i]);
  return m;
}, [id, x, y, r]);
// The opacity of every pixel of one canvas in a box of the page, row by row.
const alpha = (page, id, box) => page.evaluate(([id, box]) => {
  const c = document.getElementById(id); const b = c.getBoundingClientRect();
  const d = c.getContext('2d').getImageData(Math.round((box.x - b.left) * c.width / b.width), Math.round((box.y - b.top) * c.height / b.height), box.width, box.height).data;
  const a = [];
  for (let i = 3; i < d.length; i += 4) a.push(d[i]);
  return a;
}, [id, box]);
// Where two such pictures differ: how many pixels, and the box they lie in.
const changed = (a, b, w) => {
  const c = { n: a.length === b.length ? 0 : 1e9, x0: 1e9, y0: 1e9, x1: -1, y1: -1 };
  for (let i = 0; i < a.length && i < b.length; i++) {
    if (a[i] === b[i]) continue;
    const x = i % w; const y = (i - x) / w;
    c.n++; c.x0 = Math.min(c.x0, x); c.x1 = Math.max(c.x1, x); c.y0 = Math.min(c.y0, y); c.y1 = Math.max(c.y1, y);
  }
  return c;
};
async function drag(page, x0, y0, x1, y1) {
  await page.mouse.move(x0, y0); await page.mouse.down();
  for (let i = 1; i <= 20; i++) await page.mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20);
  await page.mouse.up();
}
// A mouse press that rests on a button, then lifts.
async function hold(page, sel, ms = 700) {
  const c = await mid(page, sel);
  await page.mouse.move(c.x, c.y); await page.mouse.down(); await sleep(ms); await page.mouse.up(); await sleep(200);
}
const rest = async (page) => { await page.keyboard.press('Escape'); await page.click('#penBtn'); await sleep(100); };

// Two lines cross at CROSS's middle (page px): the second one drawn is the one that ripples.
const CROSS = { x: 370, y: 560, width: 80, height: 80 };
const [CX, CY] = [40, 40];
const near = (c, along, aside) => c.n > 0 && c.x0 >= CX - aside && c.x1 <= CX + aside && c.y0 >= CY - along && c.y1 <= CY + along;

const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const p = await ctx.newPage(); watch(p, 'A');
  await p.goto(BASE + '/');
  await boot(p);
  ok('the private board boots', await p.evaluate(() => document.body.classList.contains('local') && document.body.classList.contains('edit')));

  // the toolbar as it comes
  const lay = await p.evaluate(() => {
    const r = (id) => document.getElementById(id).getBoundingClientRect();
    return {
      onBar: ['boldBtn', 'italicBtn', 'eraseAllBtn', 'hopBtn'].filter(id => document.getElementById(id).closest('#bar')),
      shown: ['boldBtn', 'italicBtn', 'eraseAllBtn', 'hopBtn'].filter(id => document.getElementById(id).getClientRects().length > 0),
      gap: Math.round(r('undo').left - r('eraser').right), level: Math.round(r('undo').top - r('eraser').top),
    };
  });
  ok('bold, italic and the two switches are off the toolbar and out of sight', lay.onBar.length === 0 && lay.shown.length === 0 && (await opens(p)) === '', JSON.stringify(lay));
  ok('the eraser sits right beside Undo', lay.gap >= 0 && lay.gap <= 8 && lay.level === 0, JSON.stringify(lay));
  await drag(p, 150, 200, 350, 200); await sleep(300);   // handwriting, to see that nothing below undoes it

  // a tap is not a hold
  await p.click('#eraser'); await sleep(600);
  ok('a tap takes the eraser up and shows no options', (await tool(p)) === 'eraser' && (await opens(p)) === '' && (await waited(p)) === -1, `${await tool(p)} ${await opens(p)}`);
  await p.click('#eraser'); await sleep(100);
  ok('a second tap puts it down', (await tool(p)) === 'penBtn', await tool(p));

  // a hold, by the page's own clock
  await hold(p, '#eraser', 900);
  let w = await waited(p);
  ok('holding the eraser shows its options after 0.4 s', w >= 395 && w < 700, `${w} ms`);
  ok('the options stay when the hold ends, and the eraser is in hand', (await opens(p)) === 'eraserMenu' && (await tool(p)) === 'eraser' && (await attr(p, 'eraser', 'aria-expanded')) === 'true', `${await opens(p)} ${await tool(p)}`);
  await p.keyboard.press('Escape'); await sleep(100);
  ok('Escape puts the options away and keeps the eraser', (await opens(p)) === '' && (await tool(p)) === 'eraser' && (await attr(p, 'eraser', 'aria-expanded')) === 'false', `${await opens(p)} ${await tool(p)}`);
  await hold(p, '#eraser');
  const reopened = await opens(p);
  await p.click('#eraser'); await sleep(100);
  ok('a tap on the eraser while its options show only puts them away', reopened === 'eraserMenu' && (await opens(p)) === '' && (await tool(p)) === 'eraser', `${reopened} ${await opens(p)} ${await tool(p)}`);
  await p.click('#eraser'); await sleep(100);
  ok('and the next tap puts the eraser down', (await tool(p)) === 'penBtn', await tool(p));

  // the one colour button: a tap opens the picker at once (no hold, no timer), with New colour in row 1 and the recent colours below it, latest first; a second tap, Escape
  // or a pick puts it away. Pointer up on the button shows the picker within one frame.
  await p.evaluate(() => { const t = window.__hold; window.__up = 0; document.getElementById('colorBtn').addEventListener('pointerup', () => { window.__up = performance.now(); t.open = 0; }, true); });
  await p.click('#colorBtn'); await sleep(100);
  const gap = await p.evaluate(() => Math.round(window.__hold.open - window.__up));
  ok('a tap on the colour button shows the picker within one frame of the pointer up', (await opens(p)) === 'colorMenu' && (await attr(p, 'colorBtn', 'aria-expanded')) === 'true' && gap >= 0 && gap <= 17, `${await opens(p)} ${gap} ms`);
  await p.click('#colorBtn'); await sleep(100);
  ok('a second tap puts it away and changes nothing', (await opens(p)) === '' && (await tool(p)) === 'penBtn', `${await opens(p)} ${await tool(p)}`);
  await p.click('#colorBtn'); await sleep(100);
  await p.keyboard.press('Escape'); await sleep(100);
  ok('Escape puts the colours away', (await opens(p)) === '' && (await attr(p, 'colorBtn', 'aria-expanded')) === 'false', await opens(p));
  const cur = () => p.evaluate(() => document.getElementById('colorDot').style.background || getComputedStyle(document.getElementById('colorDot')).backgroundColor);
  const rows = () => p.evaluate(() => Array.from(document.querySelectorAll('#swatches [data-c]')).map(b => b.getAttribute('data-c')).join(','));
  const mineRow = await rows();
  await p.click('#colorBtn'); await sleep(100);
  const first = await p.evaluate(() => document.querySelector('#colorMenu > button').id);
  ok('the first row of the dropdown, under the Line/Fill switch and the palette, is New colour, and the picker is not showing yet', first === 'newColour' && (await p.evaluate(() => document.getElementById('colorPicker').hidden)), first);
  await p.click('#newColour'); await sleep(100);
  ok('New colour opens the picker', !(await p.evaluate(() => document.getElementById('colorPicker').hidden)) && (await opens(p)) === 'colorMenu');
  const shade = async (fx, fy) => { const r = await p.evaluate(() => { const b = document.getElementById('shadeArea').getBoundingClientRect(); return { l: b.left, t: b.top, w: b.width, h: b.height }; }); await p.mouse.click(r.l + r.w * fx, r.t + r.h * fy); };
  await shade(0.9, 0.1); await sleep(100);
  const r1 = await rows();
  ok('picking there keeps the menu open (a pick does not close it), and the colour sits at the top of the list', (await opens(p)) === 'colorMenu' && r1.split(',')[0] !== '' && r1.split(',').length === mineRow.split(',').length + 1 && !mineRow.split(',').includes(r1.split(',')[0]), `${mineRow} -> ${r1}`);
  // the menu and the picker are still open after a pick
  await shade(0.4, 0.1); await sleep(100);
  const r2 = await rows();
  ok('a second new colour goes above the first', r2.split(',').length === r1.split(',').length + 1 && r2.split(',')[1] === r1.split(',')[0], `${r1} -> ${r2}`);
  await p.click(`#swatches [data-c="${r2.split(',')[1]}"]`); await sleep(100);
  const r3 = await rows();
  ok('re-picking a recent colour moves it to the top, with no duplicate, and the menu stays open', (await opens(p)) === 'colorMenu' && r3.split(',')[0] === r2.split(',')[1] && r3.split(',').length === r2.split(',').length && new Set(r3.split(',')).size === r3.split(',').length, `${r2} -> ${r3}`);
  await p.click('#eraser'); await sleep(100);
  const er = await tool(p);
  if ((await opens(p)) !== 'colorMenu') { await p.click('#colorBtn'); await sleep(100); }
  await p.click(`#swatches [data-c="${r3.split(',')[1]}"]`); await sleep(100);
  ok('with the eraser in hand, choosing a colour switches back to the pen', er === 'eraser' && (await tool(p)) === 'penBtn' && (await opens(p)) === 'colorMenu', `${er} ${await tool(p)} ${await opens(p)}`);
  await p.mouse.click(5, 300); await sleep(100);
  ok('a tap outside puts the picker away', (await opens(p)) === '', await opens(p));

  // a press that does not rest is not a hold
  const e = await mid(p, '#eraser'); const u = await mid(p, '#undo');
  await p.mouse.move(e.x, e.y); await p.mouse.down(); await sleep(100);
  await p.mouse.move(u.x, u.y, { steps: 5 }); await sleep(700);
  const rolled = await opens(p);
  await p.mouse.up(); await sleep(200);
  ok('a press that rolls onto the next button opens nothing, undoes nothing and changes no tool', rolled === '' && (await opens(p)) === '' && (await tool(p)) === 'penBtn' && (await at(p, 'ink', 250, 200)) > 0, `${rolled} ${await opens(p)} ${await tool(p)} ${await at(p, 'ink', 250, 200)}`);
  await p.mouse.move(e.left + 4, e.y); await p.mouse.down(); await sleep(100);
  await p.mouse.move(e.left + 32, e.y, { steps: 5 }); await sleep(700);
  const wandered = await opens(p);
  await p.mouse.up(); await sleep(200);
  ok('a press that wanders across its button is a tap', wandered === '' && (await opens(p)) === '' && (await tool(p)) === 'eraser', `${wandered} ${await opens(p)} ${await tool(p)}`);
  await rest(p);
  await p.mouse.move(e.x, e.y); await p.mouse.down(); await sleep(100);
  await p.mouse.move(e.x + 5, e.y + 3, { steps: 3 }); await sleep(700);
  await p.mouse.up(); await sleep(200);
  ok('a press that rolls a little, as a finger does, is still a hold', (await opens(p)) === 'eraserMenu' && (await tool(p)) === 'eraser', `${await opens(p)} ${await tool(p)}`);

  // the other ways to ask
  await rest(p); await events(p);
  await p.click('#eraser', { button: 'right' }); await sleep(200);
  ok('a right click on the eraser shows the same options', (await opens(p)) === 'eraserMenu' && (await tool(p)) === 'eraser', `${await opens(p)} ${await tool(p)} (${await events(p)})`);
  await p.focus('#eraser'); await p.keyboard.press('Enter'); await sleep(100);
  const entered = `${await opens(p)}|${await tool(p)}`;
  await p.keyboard.press('Enter'); await sleep(100);
  ok('the keyboard works the eraser as a tap does', entered === '|eraser' && (await tool(p)) === 'penBtn', `${entered} ${await tool(p)}`);

  // the line style opens on a tap as before, and on a hold
  await rest(p);
  await p.click('#dashBtn'); await sleep(100);
  const tapped = await opens(p);
  await p.click('#dashBtn'); await sleep(100);
  ok('a tap on the line style opens its menu, and a second tap closes it', tapped === 'dashMenu' && (await opens(p)) === '', `${tapped} ${await opens(p)}`);
  await hold(p, '#dashBtn', 900);
  w = await waited(p);
  ok('holding the line style opens the same menu, and it stays open when the hold ends', (await opens(p)) === 'dashMenu' && w >= 395 && w < 700, `${await opens(p)} ${w} ms`);
  const sw = await p.evaluate(() => document.getElementById('hopBtn').closest('#dashMenu') !== null && document.getElementById('hopBtn').getClientRects().length > 0);
  ok('the ripple switch is in that menu, and off until asked for', sw && (await checked(p, 'hopBtn')) === 'false' && (await hop(p)) === null, `${await checked(p, 'hopBtn')} ${await hop(p)}`);

  // two lines that cross: plain as they come, a small ripple when asked for
  await rest(p);
  await p.click('#shapeBtn'); await p.click('#shapeMenu [data-shape=line]');
  await drag(p, 300, 600, 520, 600); await sleep(200);
  await drag(p, 410, 500, 410, 700); await sleep(400);
  const flat = await alpha(p, 'base', CROSS);
  ok('two crossing lines are drawn', (await at(p, 'base', 330, 600)) > 0 && (await at(p, 'base', 410, 530)) > 0 && flat.filter(a => a > 0).length > 300, String(flat.filter(a => a > 0).length));
  await p.click('#dashBtn'); await p.click('#hopBtn'); await sleep(300);
  ok('the switch turns on, stays in view and is remembered', (await checked(p, 'hopBtn')) === 'true' && (await opens(p)) === 'dashMenu' && (await hop(p)) === '1', `${await checked(p, 'hopBtn')} ${await opens(p)} ${await hop(p)}`);
  const rippled = await alpha(p, 'base', CROSS);
  let c = changed(flat, rippled, CROSS.width);
  ok('with the switch on, the later line ripples where it crosses the other', c.n > 20, JSON.stringify(c));
  ok('the ripple is small: within 16 px of the crossing along the line and 10 px to its side', near(c, 16, 10), JSON.stringify(c));
  await p.click('#hopBtn'); await sleep(300);
  c = changed(flat, await alpha(p, 'base', CROSS), CROSS.width);
  ok('with the switch off again the lines are as they were', c.n === 0 && (await checked(p, 'hopBtn')) === 'false' && (await hop(p)) === '0', `${JSON.stringify(c)} ${await hop(p)}`);
  await p.click('#hopBtn'); await sleep(2300);
  await p.reload();
  await boot(p);
  const again = await alpha(p, 'base', CROSS);
  ok('after a reload the switch is still on', (await checked(p, 'hopBtn')) === 'true' && (await hop(p)) === '1' && (await opens(p)) === '', `${await checked(p, 'hopBtn')} ${await hop(p)}`);
  await p.click('#dashBtn'); await p.click('#hopBtn'); await sleep(300);
  const flat2 = await alpha(p, 'base', CROSS);
  await p.click('#hopBtn'); await sleep(300);
  const rippled2 = await alpha(p, 'base', CROSS);
  c = changed(flat2, rippled2, CROSS.width);
  ok('and the lines come back rippled, as small as before', changed(again, rippled2, CROSS.width).n === 0 && near(c, 16, 10), `${changed(again, rippled2, CROSS.width).n} ${JSON.stringify(c)}`);

  // a pen: the same hold, on the text button
  const cdp = await ctx.newCDPSession(p);
  const pen = async (sel, ms) => {
    const m = await mid(p, sel); const o = { x: Math.round(m.x), y: Math.round(m.y), pointerType: 'pen' };
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...o });
    await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', button: 'left', buttons: 1, clickCount: 1, ...o });
    await sleep(ms);
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', button: 'left', buttons: 0, clickCount: 1, ...o });
    await sleep(250);
  };
  await rest(p); await events(p);
  await pen('#textBtn', 60);
  let ev = await events(p);
  ok('a pen tap takes the text tool up and shows no options', (await tool(p)) === 'textBtn' && (await opens(p)) === '' && ev.includes('pointerdown:pen'), `${await tool(p)} ${await opens(p)} (${ev})`);
  await pen('#textBtn', 60);
  await pen('#textBtn', 900);
  w = await waited(p); ev = await events(p);
  ok('a pen held on the text button shows bold and italic after 0.4 s, and they stay when it lifts', (await opens(p)) === 'textMenu' && (await tool(p)) === 'textBtn' && w >= 395 && w < 700 && ev.includes('pointerdown:pen'), `${await opens(p)} ${await tool(p)} ${w} ms (${ev})`);
  await pen('#textBtn', 60);
  ok('a pen tap on the text button then puts them away and keeps the text tool', (await opens(p)) === '' && (await tool(p)) === 'textBtn', `${await opens(p)} ${await tool(p)}`);

  // a finger: the same hold, on the eraser
  const ctxT = await browser.newContext({ viewport: { width: 1200, height: 800 }, hasTouch: true });
  const t = await ctxT.newPage(); watch(t, 'T');
  await t.goto(BASE + '/');
  await boot(t);
  const touch = await ctxT.newCDPSession(t);
  const finger = async (sel, ms) => {
    const m = await mid(t, sel);
    await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: Math.round(m.x), y: Math.round(m.y) }] });
    await sleep(ms);
    await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await sleep(300);
  };
  await finger('#eraser', 60);
  ev = await events(t);
  ok('a finger tap takes the eraser up and shows no options', (await tool(t)) === 'eraser' && (await opens(t)) === '' && ev.includes('pointerdown:touch'), `${await tool(t)} ${await opens(t)} (${ev})`);
  await finger('#eraser', 60);
  ok('a second finger tap puts it down', (await tool(t)) === 'penBtn', await tool(t));
  await finger('#eraser', 900);
  w = await waited(t); ev = await events(t);
  ok('a finger held on the eraser shows its options after 0.4 s, and they stay when it lifts', (await opens(t)) === 'eraserMenu' && (await tool(t)) === 'eraser' && w >= 395 && w < 700 && ev.includes('pointerdown:touch'), `${await opens(t)} ${await tool(t)} ${w} ms (${ev})`);
  await finger('#eraseAllBtn', 60);
  ok('a finger tap flips the switch, which stays in view', (await checked(t, 'eraseAllBtn')) === 'true' && (await opens(t)) === 'eraserMenu', `${await checked(t, 'eraseAllBtn')} ${await opens(t)}`);
  await finger('#eraser', 60);
  ok('a finger tap on the eraser then puts the options away and keeps it in hand', (await opens(t)) === '' && (await tool(t)) === 'eraser', `${await opens(t)} ${await tool(t)}`);
  await finger('#eraser', 2000);
  ev = await events(t);
  ok('a long finger press, which the browser may also report as its own long press, still only shows the options', (await opens(t)) === 'eraserMenu' && (await tool(t)) === 'eraser', `${await opens(t)} ${await tool(t)} (${ev})`);
} catch (e) {
  errs.push('harness: ' + e.stack);
} finally {
  await browser.close();
}

// Firefox: bold and italic are behind a hold on the text button. Where there is no Firefox
// this half fails as one harness error, and the results above are still printed.
let fox;
try {
  fox = await firefox.launch();
  const ctx = await fox.newContext({ viewport: { width: 1200, height: 800 } });
  const p = await ctx.newPage(); watch(p, 'F');
  await p.goto(BASE + '/');
  await boot(p);
  ok('the private board boots in Firefox', await p.evaluate(() => document.body.classList.contains('local') && document.body.classList.contains('edit')));
  await p.click('#textBtn'); await sleep(600);
  ok('a tap takes the text tool up and shows no options', (await tool(p)) === 'textBtn' && (await opens(p)) === '' && (await waited(p)) === -1, `${await tool(p)} ${await opens(p)}`);
  await p.click('#textBtn'); await sleep(100);
  const put = await tool(p);
  await hold(p, '#textBtn', 900);
  const w = await waited(p);
  ok('holding the text button shows bold and italic after 0.4 s, both off, and takes the text tool up', put === 'penBtn' && (await opens(p)) === 'textMenu' && (await tool(p)) === 'textBtn' && (await checked(p, 'boldBtn')) === 'false' && (await checked(p, 'italicBtn')) === 'false' && w >= 395 && w < 700, `${put} ${await opens(p)} ${await tool(p)} ${w} ms`);
  await p.click('#boldBtn'); await p.click('#italicBtn'); await sleep(100);
  ok('both turn on, and the menu stays open', (await checked(p, 'boldBtn')) === 'true' && (await checked(p, 'italicBtn')) === 'true' && (await opens(p)) === 'textMenu', await opens(p));
  await p.mouse.click(300, 300); await sleep(300);
  let ed = await editor(p);
  ok('a press on the board puts the menu away and opens a text box in that style', (await opens(p)) === '' && ed.shown && ed.focus && ed.bold && ed.italic, JSON.stringify(ed));
  await p.keyboard.type('bold and italic'); await p.keyboard.press('Enter'); await sleep(300);

  // and they style the text being typed, without closing its box
  await p.mouse.click(300, 450); await sleep(300);
  await p.keyboard.type('typed ');
  await hold(p, '#textBtn');
  ed = await editor(p);
  ok('holding the text button while typing keeps the text box open and in focus', (await opens(p)) === 'textMenu' && ed.shown && ed.focus && ed.value === 'typed ' && (await tool(p)) === 'textBtn', `${await opens(p)} ${await tool(p)} ${JSON.stringify(ed)}`);
  await p.click('#italicBtn'); await sleep(100);
  ed = await editor(p);
  ok('italic turns off for the text being typed, which stays open', (await checked(p, 'italicBtn')) === 'false' && (await checked(p, 'boldBtn')) === 'true' && ed.shown && ed.focus && ed.bold && !ed.italic, JSON.stringify(ed));
  await p.keyboard.type('on'); await p.keyboard.press('Enter'); await sleep(2300);
  let tx = await texts(p);
  ok('the two texts are stored in the styles they were given', tx.length === 2 && tx.some(t => t.txt === 'bold and italic' && t.b && t.i) && tx.some(t => t.txt === 'typed on' && t.b && !t.i), JSON.stringify(tx));

  // and they restyle a text that is selected, which a change of tool would drop
  await p.keyboard.press('Escape'); await p.click('#selectBtn');
  await drag(p, 220, 250, 1150, 360); await sleep(200);   // a wide box: a machine with no fonts draws every letter a full em wide
  await hold(p, '#textBtn');
  ok('with a text selected, holding the text button shows the styles and keeps the select tool', (await opens(p)) === 'textMenu' && (await tool(p)) === 'selectBtn', `${await opens(p)} ${await tool(p)}`);
  await p.click('#boldBtn'); await sleep(2300);
  tx = await texts(p);
  ok('bold turns off for the selected text alone, and the menu and the select tool stay', (await opens(p)) === 'textMenu' && (await tool(p)) === 'selectBtn' && tx.length === 2 && tx.some(t => t.txt === 'bold and italic' && !t.b && t.i) && tx.some(t => t.txt === 'typed on' && t.b && !t.i), `${await opens(p)} ${await tool(p)} ${JSON.stringify(tx)}`);
  await p.click('#boldBtn'); await sleep(2300);
  tx = await texts(p);
  ok('and on again: the restyled text is still the selected one', tx.length === 2 && tx.some(t => t.txt === 'bold and italic' && t.b && t.i) && tx.some(t => t.txt === 'typed on' && t.b && !t.i), JSON.stringify(tx));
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
