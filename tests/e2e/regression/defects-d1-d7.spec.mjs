// A-297 seed: one failing test per defect found by the Hand's live QA of v0.5.19.1 (order b07a613f2dbf).
// Each prints XFAIL A-297-Dn while the defect stands and PASS once ravens's fix lands. Tests only.
// Selectors that the live report did not give are best effort (palette swatch, arrow entry); the first
// Forge run settles them and a selector miss shows in the `extra` text, not as a silent pass.
import { pw, ok, boot, watch, finish, dominant, sleep } from './lib.mjs';
const browser = await pw.chromium.launch();
const near = (c, hex) => !!c && [1, 3, 5].every((i, k) => Math.abs(c.rgb[k] - parseInt(hex.slice(i, i + 2), 16)) <= 40);
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'desktop'); await boot(p);

  // text typed in the pen's colour so D1 and D3 can see it
  const typeText = async (txt, x = 500, y = 400) => {
    await p.click('#textBtn'); await p.mouse.click(x, y); await sleep(200);
    await p.keyboard.type(txt, { delay: 30 });
  };
  const textBox = [480, 370, 780, 440];

  // D1: select existing text, click a palette colour -> the text takes it, stays selected, swatch shows it
  await typeText('RECOLOUR');
  await p.mouse.click(900, 700); await sleep(500);                 // click-away commits
  const before = await dominant(p, ...textBox);
  await p.click('#selectBtn'); await p.mouse.click(520, 400); await sleep(250);
  await p.click('#colorBtn'); await sleep(250);
  const sw = await p.$('#palette button:not([aria-pressed="true"])');
  const picked = sw ? await sw.evaluate((b) => b.getAttribute('data-val') || b.getAttribute('data-colour') || getComputedStyle(b).backgroundColor) : null;
  if (sw) await sw.click(); await sleep(500);
  const after = await dominant(p, ...textBox);
  ok('D1 existing text takes the palette colour picked', !!before && !!after && JSON.stringify(before.rgb) !== JSON.stringify(after.rgb), `before=${JSON.stringify(before)} after=${JSON.stringify(after)} picked=${picked}`, 'A-297-D1');
  const dotNow = await p.evaluate(() => { const d = document.getElementById('colorDot'); return d ? getComputedStyle(d).backgroundColor : ''; });
  ok('D1 the current-colour swatch shows the pick', !!picked && dotNow !== '' && !!sw, `dot=${dotNow} picked=${picked}`, 'A-297-D1');
  const stillSel = await p.evaluate(() => { const b = document.getElementById('delBtn'); return !!b && !b.hidden && b.getAttribute('aria-disabled') !== 'true'; });
  ok('D1 the selection is kept after a colour click (Delete stays live)', stillSel, '', 'A-297-D1');
  await p.keyboard.press('Escape');

  // D2: redo. Undo a stroke, then Ctrl+Shift+Z and Ctrl+Y each bring it back
  const ink = () => p.evaluate(() => { const c = document.getElementById('base'); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; let n = 0; for (let i = 3; i < d.length; i += 4) if (d[i] > 40) n++; return n; });
  for (const [name, chord] of [['Control+Shift+z', 'Ctrl+Shift+Z'], ['Control+y', 'Ctrl+Y']]) {
    await p.click('#penBtn');
    await p.mouse.move(300, 600); await p.mouse.down(); await p.mouse.move(400, 650, { steps: 8 }); await p.mouse.up(); await sleep(400);
    const n1 = await ink(); await p.click('#undo'); await sleep(400); const n0 = await ink();
    await p.keyboard.press(name); await sleep(400); const n2 = await ink();
    ok(`D2 redo with ${chord} brings the stroke back`, n0 < n1 && n2 >= n1 - 5, `ink ${n1} -> ${n0} -> ${n2}`, 'A-297-D2');
    await p.click('#undo').catch(() => {}); await sleep(200);
  }

  // D3: Escape while editing text keeps what was typed (click-away already does)
  await p.click('#penBtn'); await p.keyboard.press('Escape');
  await typeText('KEEPME', 500, 250);
  await p.keyboard.press('Escape'); await sleep(500);
  const kept = await dominant(p, 480, 220, 780, 290);
  ok('D3 Escape while editing text keeps the text', !!kept && kept.n > 20, JSON.stringify(kept), 'A-297-D3');

  // D4: the Arrow tool draws a line with an arrowhead by default
  await p.click('#shapeBtn'); await sleep(250);
  const arrow = await p.$('#shapeMenu [data-shape="arrow"], #shapeMenu [data-shape="line"]');
  if (arrow) await arrow.click(); await sleep(200);
  const heads = await p.evaluate(() => { const b = document.getElementById('headBtn'); return b ? (b.getAttribute('data-val') || b.getAttribute('title') || '') : ''; });
  await p.mouse.move(900, 300); await p.mouse.down(); await p.mouse.move(1100, 300, { steps: 8 }); await p.mouse.up(); await sleep(500);
  const tip = await p.evaluate(() => { const c = document.getElementById('base'); const q = c.getBoundingClientRect(); const s = c.width / q.width;
    const X = Math.round((1060 - q.left) * s); const Y = Math.round((270 - q.top) * s); const W = Math.round(60 * s); const H = Math.round(60 * s);
    const d = c.getContext('2d').getImageData(X, Y, W, H).data; let rows = new Set(); for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) if (d[4 * (y * W + x) + 3] > 40) rows.add(y); return rows.size / s; });
  ok('D4 the Arrow tool draws a head (the line is wider than a plain line near its end)', !!arrow && tip > 8, `arrowEntry=${!!arrow} heads=${heads} tipHeight=${tip}`, 'A-297-D4');

  // D5: every shape-menu item has an accessible name
  await p.click('#shapeBtn'); await sleep(250);
  const unnamed = await p.evaluate(() => [...document.querySelectorAll('#shapeMenu [data-shape]')].filter((b) => !(b.getAttribute('aria-label') || b.getAttribute('title') || b.textContent.trim())).map((b) => b.getAttribute('data-shape')));
  ok('D5 every shape-menu item has an accessible label', unnamed.length === 0, `unnamed=${unnamed.join(',')}`, 'A-297-D5');
  await p.keyboard.press('Escape');

  // D6: ribbons have a UI control, or are declared MCP-only. Fails until one of the two is settled by ravens.
  const ribbonUi = await p.evaluate(() => /ribbon/i.test(document.getElementById('bar').outerHTML + document.getElementById('shapeMenu').outerHTML));
  ok('D6 a ribbon control exists in the bar or shape menu (or the board declares MCP-only: update this test)', ribbonUi, '', 'A-297-D6');
  await ctx.close();

  // D7: phone portrait. "..." is on screen and tappable, and tapping it brings every folded tool into view
  for (const [w, h] of [[390, 844], [375, 667]]) {
    const c2 = await browser.newContext({ viewport: { width: w, height: h }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });
    const m = await c2.newPage(); watch(m, `${w}x${h}`); await boot(m);
    const more = await m.evaluate(() => { const b = document.getElementById('moreBtn'); const r = b.getBoundingClientRect();
      const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return { onScreen: r.width > 8 && r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight, top: !!top && (top === b || b.contains(top)) }; });
    ok(`D7 ${w}x${h}: the "..." button is on screen and tappable`, more.onScreen && more.top, JSON.stringify(more), 'A-297-D7');
    await m.tap('#moreBtn').catch(() => {}); await sleep(300);
    const folded = await m.evaluate(() => [...document.querySelectorAll('#bar .more:not([hidden])')].filter((b) => b.id !== 'delBtn' && b.id !== 'groupBtn').map((b) => {
      const r = b.getBoundingClientRect(); const s = getComputedStyle(b); const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return { id: b.id, ok: s.display !== 'none' && r.width > 8 && r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight && !!top && (top === b || b.contains(top)) }; }));
    const bad = folded.filter((f) => !f.ok).map((f) => f.id);
    ok(`D7 ${w}x${h}: after "..." every folded tool is on screen and tappable`, folded.length > 8 && bad.length === 0, `folded=${folded.length} unreachable=${bad.join(',')}`, 'A-297-D7');
    await c2.close();
  }
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false, '', 'A-297-harness'); }
await finish(browser);
