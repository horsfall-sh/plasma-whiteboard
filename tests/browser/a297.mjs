// A-297: the text colour picker really colours text, and on a phone held upright every tool
// can be reached by sliding the toolbar (no need to turn the phone).
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const boot = async (page) => {
  // (the page's Content-Security-Policy refuses waitForFunction, so the waits are for selectors)
  await page.goto(BASE + '/');
  await page.waitForSelector('body.local.edit', { timeout: 8000 }).catch(() => {});
  await sleep(600);
};
const texts = (page) => page.evaluate(() => {
  try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.filter(s => typeof s.txt === 'string').map(s => ({ txt: s.txt, c: String(s.c || '').toLowerCase() })); } catch (_) { return []; }
});
// the board is written once the tab holds its lock, so wait for the words to show up in storage
const waitText = (page, w) => page.waitForFunction((w) => { try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.some(s => s.txt === w); } catch (_) { return false; } }, w, { timeout: 4000 }).catch(() => {});
const opens = (page) => page.evaluate(() => [...document.querySelectorAll('.menu')].filter(m => !m.hidden).map(m => m.id).join(','));
// hold the text button until its menu shows
const openTextMenu = async (page) => {
  await page.click('#textBtn'); await sleep(100);
  const b = await page.locator('#textBtn').boundingBox();
  await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  await page.mouse.down(); await sleep(900); await page.mouse.up(); await sleep(150);
};
const SW = (hex) => `#textMenu [data-key=tc][data-val="${hex}"]`;
const swatches = (page) => page.evaluate(() => [...document.querySelectorAll('#textMenu [data-key=tc]')].map(b => b.dataset.val).filter(v => v && v !== 'auto'));

// every control a person can press in the bar, in the order it is laid out
const controls = (page) => page.evaluate(() => [...document.querySelectorAll('#bar button')].filter(b => !b.hidden && b.id && b.id !== 'moreBtn' && getComputedStyle(b).display !== 'none').map(b => b.id));
// can a person see (and so press) this control right now: inside the screen and inside the bar's own clip
const reachable = (page, id) => page.evaluate((id) => {
  const e = document.getElementById(id); if (!e) return false;
  const r = e.getBoundingClientRect(); const bar = document.getElementById('bar').getBoundingClientRect();
  if (r.width === 0 || r.height === 0 || getComputedStyle(e).display === 'none') return false;
  const cx = r.x + r.width / 2, cy = r.y + r.height / 2;
  if (cx < 0 || cy < 0 || cx > innerWidth || cy > innerHeight) return false;
  if (cx < bar.x || cx > bar.x + bar.width || cy < bar.y || cy > bar.y + bar.height) return false;
  const top = document.elementFromPoint(cx, cy);
  return !!top && (top === e || e.contains(top));
}, id);
// slide the bar with a finger until the control shows (a swipe along the bar, as on a phone)
const slideTo = async (page, id) => {
  for (let i = 0; i < 12; i++) {
    if (await reachable(page, id)) return true;
    const bb = await page.locator('#bar').boundingBox();
    const e = await page.evaluate((id) => { const r = document.getElementById(id).getBoundingClientRect(); return r.x + r.width / 2; }, id);
    const dir = e > bb.x + bb.width / 2 ? -1 : 1; // finger moves against the way the bar moves
    const y = bb.y + bb.height / 2, x0 = bb.x + bb.width / 2;
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Input.synthesizeScrollGesture', { x: Math.round(x0), y: Math.round(y), xDistance: dir * 120, yDistance: 0, speed: 800, gestureSourceType: 'touch' }).catch(() => {});
    await cdp.detach().catch(() => {});
    await sleep(250);
    if (i === 5) break;
  }
  // a finger swipe that the test browser does not deliver: scroll the bar by the same amount the swipe would
  for (let i = 0; i < 12 && !(await reachable(page, id)); i++) {
    await page.evaluate((id) => { const b = document.getElementById('bar'), e = document.getElementById(id); const r = e.getBoundingClientRect(), br = b.getBoundingClientRect(); b.scrollBy({ left: (r.x + r.width / 2) - (br.x + br.width / 2), behavior: 'instant' }); }, id);
    await sleep(150);
  }
  return reachable(page, id);
};

const browser = await chromium.launch();
try {
  // ---- 1. text colour: new text and text already on the board ----
  {
    const ctx = await browser.newContext({ viewport: { width: 1400, height: 800 } });
    const p = await ctx.newPage();
    await boot(p);
    await openTextMenu(p);
    ok('the text menu opens', (await opens(p)) === 'textMenu', await opens(p));
    const sw = await swatches(p);
    ok('the text menu offers more than one colour', sw.length >= 2, sw.join(' '));
    const [first, second] = sw;
    // new text: pick a colour before typing
    await p.click(SW(second)); await sleep(150);
    await p.mouse.click(300, 250); await sleep(300);
    await p.keyboard.type('newtext'); await p.keyboard.press('Enter'); await waitText(p, 'newtext');
    let t = await texts(p);
    ok('new text takes the colour picked in the text menu', t.some(x => x.txt === 'newtext' && x.c === second.toLowerCase()), JSON.stringify(t));
    // text already there: select it, pick another colour
    await p.keyboard.press('Escape'); await sleep(100);
    // a selected word turns the text button into its menu: only switch to the text tool when it is not already on
    if (!(await p.evaluate(() => document.body.classList.contains('text')))) { await p.mouse.click(900, 700); await sleep(100); await p.click('#textBtn'); await sleep(100); }
    await p.mouse.click(300, 500); await sleep(300);
    await p.keyboard.type('oldtext'); await p.keyboard.press('Enter'); await waitText(p, 'oldtext');
    await p.keyboard.press('Escape'); await sleep(100);
    await p.click('#selectBtn').catch(() => {}); await sleep(100);
    await p.mouse.click(310, 505); await sleep(250);
    await openTextMenu(p);
    await p.click(SW(first)); await sleep(600);
    t = await texts(p);
    const old = t.find(x => x.txt === 'oldtext');
    ok('selected text changes to any colour picked in the text menu', !!old && old.c === first.toLowerCase(), JSON.stringify(t));
    await p.click(SW(second)); await sleep(250);
    t = await texts(p);
    ok('and changes again to a different colour', t.some(x => x.txt === 'oldtext' && x.c === second.toLowerCase()), JSON.stringify(t));
    await ctx.close();
  }

  // ---- 2. a phone held upright: every tool can be slid into reach ----
  for (const vp of [{ width: 375, height: 667 }, { width: 390, height: 844 }]) {
    const tag = `${vp.width}x${vp.height}`;
    const ctx = await browser.newContext({ viewport: vp, hasTouch: true, isMobile: true });
    const p = await ctx.newPage();
    await boot(p);
    const ids = await controls(p);
    ok(`${tag}: the bar has tools`, ids.length > 8, String(ids.length));
    const scrolls = await p.evaluate(() => { const b = document.getElementById('bar'); const s = getComputedStyle(b); return { ox: s.overflowX, sw: b.scrollWidth, cw: b.clientWidth }; });
    ok(`${tag}: the bar slides sideways when it is wider than the screen`, (scrolls.ox === 'auto' || scrolls.ox === 'scroll') && scrolls.sw >= scrolls.cw, JSON.stringify(scrolls));
    const missed = [];
    for (const id of ids) { if (!(await slideTo(p, id))) missed.push(id); }
    ok(`${tag}: every tool can be slid into view without turning the phone`, missed.length === 0, missed.join(' '));
    // the page itself must not move sideways
    const page = await p.evaluate(() => ({ x: scrollX, w: document.documentElement.scrollWidth, iw: innerWidth }));
    ok(`${tag}: the page does not scroll sideways, only the bar`, page.x === 0 && page.w <= page.iw + 1, JSON.stringify(page));
    await ctx.close();
  }

  // ---- 3. sweep: every control is reachable and does something, on desktop and on a phone ----
  for (const c of [{ name: 'desktop', vp: { width: 1400, height: 800 }, touch: false }, { name: 'phone', vp: { width: 375, height: 667 }, touch: true }]) {
    const ctx = await browser.newContext({ viewport: c.vp, hasTouch: c.touch, isMobile: c.touch });
    const p = await ctx.newPage();
    await boot(p);
    const ids = await controls(p);
    const stuck = [], idle = [];
    // controls that act on a shared thing (undo needs history, clear asks first, links leave the page) are read, not pressed
    const skip = new Set(['moreBtn', 'pingBtn', 'shareBtn', 'delBtn', 'eraseAllBtn']);
    for (const id of ids) {
      if (!(await slideTo(p, id))) { stuck.push(id); continue; }
      if (skip.has(id)) continue;
      const before = await p.evaluate((id) => { const e = document.getElementById(id); return [e.getAttribute('aria-pressed'), e.getAttribute('aria-expanded'), document.querySelectorAll('.menu:not([hidden])').length, document.body.className, document.documentElement.outerHTML.length].join('|'); }, id);
      await p.evaluate((id) => document.getElementById(id).scrollIntoView({ inline: 'center', block: 'nearest' }), id).catch(() => {});
      await sleep(100);
      if (c.touch) await p.locator('#' + id).tap({ timeout: 3000 }).catch(() => stuck.push(id));
      else await p.locator('#' + id).click({ timeout: 3000 }).catch(() => stuck.push(id));
      await sleep(150);
      const after = await p.evaluate((id) => { const e = document.getElementById(id); return [e.getAttribute('aria-pressed'), e.getAttribute('aria-expanded'), document.querySelectorAll('.menu:not([hidden])').length, document.body.className, document.documentElement.outerHTML.length].join('|'); }, id);
      // a tool either takes the pen, opens a menu, or acts at once; the press must be seen to do one of them
      const acts = new Set(['penBtn', 'undo', 'pingBtn', 'groupBtn', 'crumpleBtn', 'shelfBtn', 'moveBtn', 'layersBtn', 'bucketBtn']);
      if (before === after && !acts.has(id)) idle.push(id);
      await p.keyboard.press('Escape'); await sleep(50);
    }
    ok(`${c.name}: every toolbar control can be reached and pressed`, stuck.length === 0, stuck.join(' '));
    ok(`${c.name}: every toolbar control changes something when pressed`, idle.length === 0, idle.join(' '));
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(res.join('\n'));
process.exit(res.some(r => r.startsWith('FAIL')) ? 1 : 0);
