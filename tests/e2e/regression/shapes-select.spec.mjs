// A-297 round 2: for each shape in the shape menu: draw it, select it, move it by a drag, delete it, undo the
// delete. Read back from the base canvas pixels. Shapes are drawn one at a time in the same spot.
import { pw, ok, boot, watch, finish, sleep } from './lib.mjs';
const browser = await pw.chromium.launch();
const SHAPES = ['rect', 'ellipse', 'tri', 'cyl', 'diamond', 'hex', 'para', 'doc', 'frame'];
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'shapes'); await boot(p);
  const box = (x0, y0, x1, y1) => p.evaluate(([x0, y0, x1, y1]) => {
    const c = document.getElementById('base'); const q = c.getBoundingClientRect(); const sx = c.width / q.width;
    const X = Math.round((x0 - q.left) * sx); const Y = Math.round((y0 - q.top) * sx); const W = Math.round((x1 - x0) * sx); const H = Math.round((y1 - y0) * sx);
    const d = c.getContext('2d').getImageData(X, Y, W, H).data; let l = W, t = H, r = -1, b = -1;
    for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) if (d[4 * (y * W + x) + 3] > 40) { if (x < l) l = x; if (x > r) r = x; if (y < t) t = y; if (y > b) b = y; }
    return r < 0 ? null : { l: x0 + l / sx, t: y0 + t / sx, r: x0 + r / sx, b: y0 + b / sx };
  }, [x0, y0, x1, y1]);
  const drag = async (a, b) => { await p.mouse.move(a[0], a[1]); await p.mouse.down(); await p.mouse.move(b[0], b[1], { steps: 8 }); await p.mouse.up(); await sleep(450); };
  const AREA = [200, 200, 1000, 600];
  for (const s of SHAPES) {
    // a clean board for each shape, so the ink measured is only this shape's
    await p.evaluate(() => { localStorage.clear(); }); await boot(p);
    await p.click('#shapeBtn'); await sleep(200);
    const item = await p.$(`#shapeMenu [data-shape="${s}"]`);
    if (!item) { ok(`${s}: is in the shape menu`, false, '', null); continue; }
    await item.click(); await sleep(150);
    await drag([300, 300], [500, 440]);
    const b0 = await box(...AREA);
    ok(`${s}: draws something`, !!b0, JSON.stringify(b0));
    if (!b0) continue;
    // an unfilled shape is hit on its outline, not its middle: find the first inked pixel on the middle row
    const my = b0.t + (b0.b - b0.t) * 0.3;   // not the middle: the selected shape's resize handles sit on the edge midpoints
    const edge = await p.evaluate(([y, x0, x1]) => {
      const c = document.getElementById('base'); const q = c.getBoundingClientRect(); const sx = c.width / q.width;
      const Y = Math.round((y - q.top) * sx); const X0 = Math.round((x0 - q.left) * sx); const W = Math.round((x1 - x0) * sx);
      const d = c.getContext('2d').getImageData(X0, Y, W, 1).data;
      for (let i = 0; i < W; i++) if (d[4 * i + 3] > 40) return x0 + (i + 2) / sx;
      return null;
    }, [my, b0.l - 4, b0.r + 4]);
    const ex = edge ?? (b0.l + 2);
    await p.click('#selectBtn'); await sleep(600);   // no click first: a click then a press within 400 ms is a double-click (text edit)
    await drag([ex, my], [ex + 150, my + 60]);
    const b1 = await box(...AREA);
    ok(`${s}: moves by a drag`, !!b1 && b1.l - b0.l > 80 && b1.t - b0.t > 30, `${JSON.stringify(b0)} -> ${JSON.stringify(b1)}`);
    await p.keyboard.press('Delete'); await sleep(450);
    const b2 = await box(...AREA);
    ok(`${s}: Delete removes it`, b2 === null, JSON.stringify(b2));
    await p.click('#undo'); await sleep(450);
    const b3 = await box(...AREA);
    ok(`${s}: undo brings it back`, !!b3, JSON.stringify(b3));
  }
  await ctx.close();
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false); }
await finish(browser);
