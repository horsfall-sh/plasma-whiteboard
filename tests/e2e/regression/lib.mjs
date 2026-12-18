// shared helpers for the A-297 regression specs. Same style as tests/browser: playwright-core,
// one PASS / FAIL line per check. A check that is KNOWN broken carries its A-297 id and prints
// XFAIL while it fails (does not fail the run) and PASS once the fix lands, so it turns green on its own.
import { createRequire } from 'module';
export const pw = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
export const BASE = process.argv[2] || 'http://127.0.0.1:8799';
export const res = [];
export const errs = [];
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// ok(name, cond, extra, known): known is an A-297 id such as 'A-297-text-colour'
export const ok = (name, cond, extra = '', known = '') => {
  const tag = cond ? 'PASS' : known ? 'XFAIL ' + known : 'FAIL';
  res.push(`${tag} ${name}${extra ? ' ' + extra : ''}`);
};
export function watch(page, tag) {
  page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') errs.push(`${tag} console.${m.type()}: ${m.text()}`); });
  page.on('pageerror', (e) => errs.push(`${tag} pageerror: ${e.message}`));
}
// the private board at "/", ready for editing (the page's CSP refuses waitForFunction: wait for selectors)
export const boot = async (page) => {
  await page.goto(BASE + '/');
  await page.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(500);
};
// the 25 tools of the bar in the order of web/index.html #bar (A-142)
export const TOOLS = ['colorBtn', 'penBtn', 'textBtn', 'pingBtn', 'shapeBtn', 'styleBtn', 'dashBtn', 'headBtn', 'routeBtn',
  'selectBtn', 'bucketBtn', 'groupBtn', 'delBtn', 'eraser', 'undo', 'crumpleBtn', 'shelfBtn', 'moveBtn',
  'zoomOut', 'zoomReset', 'zoomIn', 'gridBtn', 'layersBtn', 'shareBtn', 'moreBtn'];
// the dominant coloured pixel group painted on the base and ink canvases inside a page rectangle, or null
export const dominant = (page, x0, y0, x1, y1) => page.evaluate(([x0, y0, x1, y1]) => {
  let best = null; let bn = 0;
  for (const id of ['base', 'ink']) {
    const c = document.getElementById(id); const q = c.getBoundingClientRect();
    const sx = c.width / q.width; const sy = c.height / q.height;
    const X = Math.max(0, Math.round((x0 - q.left) * sx)); const Y = Math.max(0, Math.round((y0 - q.top) * sy));
    const W = Math.round((x1 - x0) * sx); const H = Math.round((y1 - y0) * sy);
    if (W <= 0 || H <= 0) continue;
    const d = c.getContext('2d').getImageData(X, Y, W, H).data; const m = new Map();
    for (let i = 0; i < d.length; i += 4) {
      if (d[i + 3] < 250) continue;
      const k = [d[i] >> 5, d[i + 1] >> 5, d[i + 2] >> 5].join(',');
      m.set(k, (m.get(k) || 0) + 1);
    }
    for (const [k, n] of m) if (n > bn) { bn = n; best = k.split(',').map((v) => (Number(v) << 5) + 16); }
  }
  return best ? { rgb: best, n: bn } : null;
}, [x0, y0, x1, y1]);
export const finish = async (browser) => {
  await browser.close();
  if (errs.length) res.push(`NOTE ${errs.length} console error or warning line(s): ${errs.slice(0, 3).join(' | ').slice(0, 300)}`);
  console.log(res.join('\n'));
  process.exit(res.some((r) => r.startsWith('FAIL')) ? 1 : 0);
};

// press and hold a toolbar button (the text, pen and shape menus open on a hold of 400 ms)
export const hold = async (page, sel, ms = 700) => {
  const r = await page.evaluate((s) => { const q = document.querySelector(s).getBoundingClientRect(); return [q.left + q.width / 2, q.top + q.height / 2]; }, sel);
  await page.mouse.move(r[0], r[1]); await page.mouse.down(); await sleep(ms); await page.mouse.up(); await sleep(250);
};
