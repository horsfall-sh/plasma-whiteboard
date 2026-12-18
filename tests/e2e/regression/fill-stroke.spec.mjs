// A-297 round 2: fill, no fill and outline colour on a drawn rectangle, then undo. Read back from the base canvas.
// Swatches are the styleMenu buttons [data-key="fill"|"stroke"][data-val]. A selector miss shows in `extra`.
import { pw, ok, boot, watch, finish, sleep } from './lib.mjs';
const browser = await pw.chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'fill'); await boot(p);
  const px = (x, y) => p.evaluate(([x, y]) => {
    const c = document.getElementById('base'); const q = c.getBoundingClientRect(); const s = c.width / q.width;
    const d = c.getContext('2d').getImageData(Math.round((x - q.left) * s), Math.round((y - q.top) * s), 1, 1).data; return [d[0], d[1], d[2], d[3]];
  }, [x, y]);
  const near = (c, hex, tol = 30) => !!c && c[3] > 200 && [1, 3, 5].every((i, k) => Math.abs(c[k] - parseInt(hex.slice(i, i + 2), 16)) <= tol);
  const drag = async (a, b) => { await p.mouse.move(a[0], a[1]); await p.mouse.down(); await p.mouse.move(b[0], b[1], { steps: 8 }); await p.mouse.up(); await sleep(450); };
  const swatch = async (key, val) => {
    await p.click('#styleBtn'); await sleep(250);
    const b = await p.$(`#styleMenu [data-key="${key}"][data-val="${val}"]`);
    if (b) await b.click().catch(() => {});
    await sleep(500); return !!b;
  };
  await p.click('#shapeBtn'); await sleep(200);
  await (await p.$('#shapeMenu [data-shape="rect"]')).click(); await sleep(150);
  await drag([400, 300], [700, 500]);
  await p.click('#selectBtn'); await p.mouse.click(400, 400); await sleep(300);   // on the left edge
  const had = await swatch('fill', '#fee2e2');
  const f1 = await px(550, 400);
  ok('fill: light red swatch is in the style menu', had, '');
  ok('fill: the picked fill shows inside the rectangle', near(f1, '#fee2e2'), JSON.stringify(f1));
  await p.mouse.click(400, 400); await sleep(600);   // Escape would clear the selection: pick the shape again
  const had2 = await swatch('fill', 'none');
  const f2 = await px(550, 400);
  ok('no fill: the inside is empty again', had2 && f2[3] < 40, JSON.stringify(f2));
  await p.mouse.click(400, 400); await sleep(600);
  const had3 = await swatch('stroke', '#dc2626');
  let edge = null;
  for (const dx of [-2, -1, 0, 1, 2]) { const c = await px(400 + dx, 400); if (c[3] > 200) { edge = c; break; } }
  ok('outline: the picked outline colour is drawn on the edge', had3 && near(edge, '#dc2626', 50), JSON.stringify(edge));
  await p.click('#undo'); await sleep(450);
  let e2 = null;
  for (const dx of [-2, -1, 0, 1, 2]) { const c = await px(400 + dx, 400); if (c[3] > 200) { e2 = c; break; } }
  ok('undo puts the old outline colour back', !!e2 && !near(e2, '#dc2626', 50), JSON.stringify(e2));
  await ctx.close();
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false); }
await finish(browser);
