// every tool of the bar exists, is visible and enabled for an editor on a desktop window (1440x900);
// the ones that open a menu or panel open it and close it again; the toggles toggle (A-142, A-297).
import { pw, ok, boot, watch, finish, TOOLS, sleep, hold } from './lib.mjs';
const browser = await pw.chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'desktop'); await boot(p);
  const ids = await p.evaluate(() => [...document.querySelectorAll('#bar > button')].map((b) => b.id));
  ok('bar lists the 25 tools in the A-142 order', JSON.stringify(ids) === JSON.stringify(TOOLS), ids.join(','));
  for (const id of TOOLS) {
    if (id === 'delBtn' || id === 'groupBtn') continue;   // only live with a selection
    if (id === 'pingBtn' || id === 'moreBtn') continue;   // ping is hidden on a private local board (app.css), more only shows on a phone width
    const st = await p.evaluate((id) => {
      const b = document.getElementById(id); if (!b) return null;
      const r = b.getBoundingClientRect(); const s = getComputedStyle(b);
      return { w: r.width, h: r.height, shown: s.display !== 'none' && s.visibility !== 'hidden', off: b.disabled || b.inert };
    }, id);
    ok(`tool ${id} is drawn, sized and enabled`, !!st && st.shown && st.w > 8 && st.h > 8 && !st.off, JSON.stringify(st));
  }
  for (const [btn, menu] of [['colorBtn', 'colorMenu'], ['shapeBtn', 'shapeMenu'], ['styleBtn', 'styleMenu'], ['dashBtn', 'dashMenu'], ['headBtn', 'headMenu'], ['routeBtn', 'routeMenu'], ['gridBtn', 'gridMenu'], ['textBtn', 'textMenu']]) {
    if (btn === 'textBtn') await hold(p, '#textBtn'); else await p.click('#' + btn);   // the text menu opens on a hold
    await sleep(250);
    const open = await p.evaluate((m) => { const e = document.getElementById(m); return !!e && !e.hidden; }, menu);
    ok(`${btn} ${btn === 'textBtn' ? 'held opens' : 'opens'} ${menu}`, open);
    await p.keyboard.press('Escape'); await sleep(150);
    const shut = await p.evaluate((m) => { const e = document.getElementById(m); return !e || e.hidden; }, menu);
    ok(`Escape closes ${menu}`, shut);
  }
  for (const [btn, panel] of [['layersBtn', 'layersPanel'], ['shelfBtn', 'shelfPanel'], ['shareBtn', 'sharePanel']]) {
    await p.click('#' + btn); await sleep(250);
    const open = await p.evaluate((m) => { const e = document.getElementById(m); return !!e && !e.hidden; }, panel);
    ok(`${btn} opens ${panel}`, open);
    await p.keyboard.press('Escape'); await sleep(150);
    await p.evaluate((m) => { const c = document.querySelector('#' + m + ' [data-close]'); if (c && !document.getElementById(m).hidden) c.click(); }, panel);
    await sleep(150);
  }
  for (const id of ['selectBtn', 'bucketBtn', 'moveBtn', 'penBtn']) {
    await p.click('#' + id); await sleep(150);
    const on = await p.evaluate((id) => { const b = document.getElementById(id); return b.getAttribute('aria-pressed') === 'true' || b.classList.contains('on'); }, id);
    ok(`${id} becomes the active tool`, on);
  }
  const z0 = await p.textContent('#zoomReset');
  await p.click('#zoomIn'); await sleep(200); const z1 = await p.textContent('#zoomReset');
  await p.click('#zoomOut'); await p.click('#zoomOut'); await sleep(200); const z2 = await p.textContent('#zoomReset');
  await p.click('#zoomReset'); await sleep(200); const z3 = await p.textContent('#zoomReset');
  ok('zoom in raises and zoom out lowers the readout', parseInt(z1) > parseInt(z0) && parseInt(z2) < parseInt(z0), `${z0} ${z1} ${z2}`);
  ok('zoom reset goes back to the fit and leaves the zoomed-out level', z3.trim() !== z2.trim() && parseInt(z3) > 0, `${z3} after ${z2} (start ${z0})`);
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false); }
await finish(browser);
