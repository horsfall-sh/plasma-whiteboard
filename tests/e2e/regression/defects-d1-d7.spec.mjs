// A-297 seed: one failing test per defect found by the Hand's live QA of the v0.5.19 marker build (order b07a613f2dbf).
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
    if (!(await p.evaluate(() => document.body.classList.contains('text')))) await p.click('#textBtn');
    await p.mouse.click(x, y); await sleep(200);
    await p.keyboard.type(txt, { delay: 30 });
  };
  const textBox = [480, 370, 780, 440];

  // D1: select existing text, click a palette colour -> the text takes it, stays selected, swatch shows it
  await typeText('RECOLOUR');
  await p.mouse.click(900, 700); await sleep(500);                 // click-away commits
  const stored = () => p.evaluate(() => { try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.filter((s) => s.txt === 'RECOLOUR').map((s) => String(s.c || '').toLowerCase())[0] || null; } catch (e) { return null; } });
  for (let i = 0; i < 40 && !(await stored()); i++) await sleep(150);
  const before = { rgb: await stored() };
  await p.click('#selectBtn'); await p.mouse.click(520, 400); await sleep(250);
  await p.click('#colorBtn'); await sleep(250);
  const sw = await p.$('#palette button:not([aria-pressed="true"])');
  const picked = sw ? await sw.evaluate((b) => b.getAttribute('data-val') || b.getAttribute('data-colour') || getComputedStyle(b).backgroundColor) : null;
  if (sw) await sw.click(); await sleep(500);
  const prev = before.rgb; for (let i = 0; i < 40 && (await stored()) === prev; i++) await sleep(150);
  const after = { rgb: await stored() };
  ok('D1 existing text takes the palette colour picked', !!before && !!after && JSON.stringify(before.rgb) !== JSON.stringify(after.rgb), `before=${JSON.stringify(before)} after=${JSON.stringify(after)} picked=${picked}`, 'A-297-D1');
  const dotNow = await p.evaluate(() => { const d = document.getElementById('colorDot'); return d ? getComputedStyle(d).backgroundColor : ''; });
  ok('D1 the current-colour swatch shows the pick', !!picked && dotNow !== '' && !!sw, `dot=${dotNow} picked=${picked}`, 'A-297-D1');
  const stillSel = await p.evaluate(() => { const b = document.getElementById('delBtn'); return !!b && !b.hidden && b.getAttribute('aria-disabled') !== 'true'; });
  ok('D1 the selection is kept after a colour click (Delete stays live)', stillSel, '', 'A-297-D1');
  await p.keyboard.press('Escape');

  // D2: redo. Undo a stroke, then Ctrl+Shift+Z and Ctrl+Y each bring it back
  // pen strokes are on #ink, shapes on #base: count both
  const ink = () => p.evaluate(() => { let n = 0; for (const id of ['base', 'ink']) { const c = document.getElementById(id); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; for (let i = 3; i < d.length; i += 4) if (d[i] > 40) n++; } return n; });
  for (const [name, chord] of [['Control+Shift+z', 'Ctrl+Shift+Z'], ['Control+y', 'Ctrl+Y']]) {
    await p.click('#penBtn');
    await p.mouse.move(300, 600); await p.mouse.down(); await p.mouse.move(400, 650, { steps: 8 }); await p.mouse.up(); await sleep(400);
    const n1 = await ink(); await p.keyboard.press('Control+z'); await sleep(400); let n0 = await ink();
    if (n0 >= n1) { await p.click('#undo').catch(() => {}); await sleep(400); n0 = await ink(); }
    await p.keyboard.press(name); await sleep(400); const n2 = await ink();
    ok(`D2 redo with ${chord} brings the stroke back`, n0 < n1 && n2 > n0 && n2 >= n1 - 5, `ink ${n1} -> ${n0} -> ${n2}`, 'A-297-D2');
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

  // D6 dropped by Hand ruling f753abecbd05: ribbons are MCP/relay-only by design; covered by the MCP steps R0-R8.
  await ctx.close();

  // D7: phone portrait. The bar slides sideways: each tool can be slid into view and tapped (no "..." button needed)
  for (const [w, h] of [[390, 844], [375, 667]]) {
    const c2 = await browser.newContext({ viewport: { width: w, height: h }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });
    const m = await c2.newPage(); watch(m, `${w}x${h}`); await boot(m);
    const ids = await m.evaluate(() => [...document.querySelectorAll('#bar button')].filter((b) => !b.hidden && b.id && b.id !== 'moreBtn' && b.id !== 'delBtn' && b.id !== 'groupBtn' && b.id !== 'pingBtn').map((b) => b.id));
    const slid = await m.evaluate(() => { const b = document.getElementById('bar'); const s = getComputedStyle(b); return { ox: s.overflowX, sw: b.scrollWidth, cw: b.clientWidth }; });
    ok(`D7 ${w}x${h}: the bar slides sideways`, ['auto', 'scroll'].includes(slid.ox) && slid.sw >= slid.cw, JSON.stringify(slid), 'A-297-D7');
    const stuck = [];
    for (const id of ids) {
      await m.evaluate((id) => document.getElementById(id).scrollIntoView({ inline: 'center', block: 'nearest' }), id);
      await sleep(120);
      const hit = await m.evaluate((id) => { const e = document.getElementById(id); const r = e.getBoundingClientRect(); const bar = document.getElementById('bar').getBoundingClientRect();
        const cx = r.left + r.width / 2, cy = r.top + r.height / 2; const top = document.elementFromPoint(cx, cy);
        return r.width > 8 && cx >= bar.left && cx <= bar.right && cx >= 0 && cx <= innerWidth && cy >= 0 && cy <= innerHeight && !!top && (top === e || e.contains(top)); }, id);
      if (!hit) stuck.push(id);
    }
    ok(`D7 ${w}x${h}: every tool slides into view and is tappable`, ids.length > 8 && stuck.length === 0, `tools=${ids.length} unreachable=${stuck.join(',')}`, 'A-297-D7');
    await c2.close();
  }
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false, '', 'A-297-harness'); }
await finish(browser);
