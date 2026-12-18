// A-297 (colour picker): three header indicators (line, fill, gradient second colour), no fill is a
// checkerboard, and switching a gradient off returns to a plain fill with no stale second colour.
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const hex = (c) => { const m = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(c || ''); return m ? '#' + [1, 2, 3].map(i => (+m[i]).toString(16).padStart(2, '0')).join('') : ''; };
const shapes = (p) => p.evaluate(() => { try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.filter(s => s.sh); } catch (e) { return []; } });
const dots = (p) => p.evaluate(() => {
  const g = (id) => { const e = document.getElementById(id); if (!e) return null; const cs = getComputedStyle(e);
    return { shown: !e.hidden && cs.display !== 'none', none: e.classList.contains('none'), act: e.classList.contains('act'), bg: cs.backgroundColor, img: cs.backgroundImage, title: e.title }; };
  return { line: g('colorDot'), fill: g('fillDot'), grad: g('gradDot') };
});
const gradHex = (img) => (img.match(/rgb\([^)]*\)/g) || []).map(hex);
const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1400, height: 800 } });
  const p = await ctx.newPage();
  await p.goto(BASE + '/'); await p.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {}); await sleep(600);
  // draw a square and select it
  await p.click('#shapeBtn'); await sleep(100); await p.click('#shapeMenu [data-shape=rect]'); await sleep(100);
  await p.mouse.move(300, 250); await p.mouse.down();
  for (let i = 1; i <= 20; i++) await p.mouse.move(300 + 160 * i / 20, 250 + 160 * i / 20);
  await p.mouse.up(); await sleep(300);
  await p.click('#selectBtn'); await sleep(100);
  await p.mouse.click(380, 250); await sleep(300); // on its top side
  let s = (await shapes(p))[0];
  ok('a square is on the board', !!s);
  let d = await dots(p);
  ok('the header has three indicators: line, fill, gradient second colour', d.line && d.fill && d.grad);
  ok('each indicator says what it is on hover', /line/i.test(d.line?.title || '') && /fill/i.test(d.fill?.title || '') && /gradient/i.test(d.grad?.title || ''));
  ok('no gradient: the gradient indicator is hidden', d.grad && !d.grad.shown);
  const stroke = (s?.c || '').toLowerCase();
  ok('the line indicator shows the shape\'s real stroke colour', hex(d.line?.bg) === stroke, `(${hex(d.line?.bg)} vs ${stroke})`);

  // open the menu, go to the fill, pick a gradient
  await p.click('#colorBtn'); await sleep(200);
  await p.click('#slotSecondary'); await sleep(150);
  await p.click('#gradOn'); await sleep(300);
  s = (await shapes(p))[0]; d = await dots(p);
  ok('gradient on: the shape stores a gradient', !!s?.st?.gr, JSON.stringify(s?.st || {}));
  ok('gradient on: the gradient indicator is shown', d.grad.shown);
  ok('gradient on: the gradient indicator is the second colour', !!s?.st?.gr && d.grad.shown && hex(d.grad.bg) === ('#' + (s.st.gr.to >>> 0).toString(16).padStart(6, '0')), `(${hex(d.grad.bg)} vs ${JSON.stringify(s?.st?.gr)})`);
  ok('gradient on: the line indicator is still the real stroke', hex(d.line.bg) === stroke);
  ok('gradient on: the active indicator is outlined', d.fill.act || d.grad.act);

  // off again: a plain fill, nothing stale
  await p.click('#gradFlat'); await sleep(300);
  s = (await shapes(p))[0]; d = await dots(p);
  ok('gradient off: the shape has no gradient', !s?.st?.gr, JSON.stringify(s?.st || {}));
  ok('gradient off: the gradient indicator is gone', !d.grad.shown);
  const fc = (s?.st?.fc || '').toLowerCase();
  ok('gradient off: the fill indicator is the shape\'s solid fill', !!fc && !d.fill.none && hex(d.fill.bg) === fc, `(${hex(d.fill.bg)} vs ${fc})`);
  ok('gradient off: the fill indicator is not a gradient', !/gradient/.test(d.fill.img) || d.fill.img === 'none');

  // no fill: a checkerboard, not the slash circle
  await p.click('#palette [data-c=none]').catch(() => {}); await sleep(300);
  s = (await shapes(p))[0]; d = await dots(p);
  ok('no fill: the shape has no fill', !s?.st?.fc || s.st.fc === 'none', JSON.stringify(s?.st || {}));
  ok('no fill: the fill indicator is the checkerboard', d.fill.none && /conic|repeating|linear/.test(d.fill.img) && !/rgb\(2[0-9]{2},\s*[0-6]?\d,\s*[0-6]?\d\)/.test(d.fill.img.replace(/rgb\(255, 255, 255\)/g, '')), d.fill.img.slice(0, 80));
  ok('no fill: the gradient indicator stays hidden', !d.grad.shown);
  ok('no fill: the palette shows no stale gradient (no-fill is chosen)', await p.evaluate(() => !!document.querySelector('#palette [data-c=none].on')));
  await ctx.close();
} finally { await browser.close(); }
console.log(res.join('\n'));
process.exit(res.some(r => r.startsWith('FAIL')) ? 1 : 0);
