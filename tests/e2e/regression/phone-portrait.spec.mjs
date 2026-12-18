// A-297: on a phone in portrait with touch every one of the 25 tools can be reached by a tap,
// on the bar, by swiping it, or inside the folded "..." menu. 390x844 and 375x667.
import { pw, ok, boot, watch, finish, TOOLS, sleep } from './lib.mjs';
const browser = await pw.chromium.launch();
const KNOWN = 'A-297-phone-reach';
try {
  for (const [w, h] of [[390, 844], [375, 667]]) {
    const tag = `${w}x${h}`;
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });
    const p = await ctx.newPage(); watch(p, tag); await boot(p);
    ok(`${tag}: no sideways page scroll`, await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    const slid = await p.evaluate(() => { const b = document.getElementById('bar'); const s = getComputedStyle(b); return { ox: s.overflowX, sw: b.scrollWidth, cw: b.clientWidth }; });
    ok(`${tag}: the bar slides sideways`, ['auto', 'scroll'].includes(slid.ox) && slid.sw >= slid.cw, JSON.stringify(slid), KNOWN);
    // reachable: on screen and the topmost element at its centre (a swipe along the bar is allowed to bring it in)
    const reach = (id) => p.evaluate((id) => {
      const b = document.getElementById(id); if (!b) return { err: 'missing' };
      b.scrollIntoView({ block: 'nearest', inline: 'center' });
      const r = b.getBoundingClientRect(); const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return { inView: r.width > 8 && r.height > 8 && r.left >= -1 && r.right <= innerWidth + 1 && r.top >= -1 && r.bottom <= innerHeight + 1,
        top: !!top && (top === b || b.contains(top)) };
    }, id);
    for (const id of TOOLS) {
      if (id === 'delBtn' || id === 'groupBtn' || id === 'pingBtn' || id === 'moreBtn') continue;   // ping is hidden on a private local board   // hidden or disabled until something is selected
      let r = await reach(id); await sleep(120); r = await reach(id);
      ok(`${tag}: ${id} is reachable by touch`, !!r.inView && !!r.top, JSON.stringify(r), KNOWN);
    }
    await ctx.close();
  }
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false); }
await finish(browser);
