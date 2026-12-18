// A-297 round 2: marquee select two shapes, group them, move them as one, ungroup, delete, undo.
import { pw, ok, boot, watch, finish, sleep } from './lib.mjs';
const browser = await pw.chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'group'); await boot(p);
  const ink = (x0, y0, x1, y1) => p.evaluate(([x0, y0, x1, y1]) => {
    const c = document.getElementById('base'); const q = c.getBoundingClientRect(); const s = c.width / q.width;
    const X = Math.round((x0 - q.left) * s), Y = Math.round((y0 - q.top) * s), W = Math.round((x1 - x0) * s), H = Math.round((y1 - y0) * s);
    const d = c.getContext('2d').getImageData(X, Y, W, H).data; let n = 0; for (let i = 3; i < d.length; i += 4) if (d[i] > 40) n++; return n;
  }, [x0, y0, x1, y1]);
  const drag = async (a, b) => { await p.mouse.move(a[0], a[1]); await p.mouse.down(); await p.mouse.move(b[0], b[1], { steps: 8 }); await p.mouse.up(); await sleep(450); };
  const canGroup = () => p.evaluate(() => { const b = document.getElementById('groupBtn'); return !!b && b.getAttribute('aria-disabled') !== 'true'; });
  for (const [s, a, b] of [['rect', [300, 250], [450, 350]], ['ellipse', [600, 250], [750, 350]]]) {
    await p.click('#shapeBtn'); await sleep(200);
    await (await p.$(`#shapeMenu [data-shape="${s}"]`)).click(); await sleep(150);
    await drag(a, b);
  }
  const n0 = await ink(250, 200, 850, 400);
  ok('two shapes drawn', n0 > 200, `ink=${n0}`);
  await p.click('#selectBtn'); await sleep(150);
  await drag([260, 210], [820, 390]);   // marquee around both
  ok('marquee over both shapes enables Group', await canGroup(), '');
  if (await canGroup()) { await p.evaluate(() => document.getElementById('groupBtn').click()); await sleep(400); }
  await drag([375, 300], [375, 520]);   // drag from inside the first shape, down 220
  const moved = await ink(250, 400, 850, 650);
  const stay = await ink(250, 200, 850, 400);
  ok('a grouped drag moves both shapes together', moved > 200 && stay < n0 / 4, `moved=${moved} left=${stay}`);
  await p.click('#undo'); await sleep(400);
  const back = await ink(250, 200, 850, 400);
  ok('undo puts the group back', back > n0 / 2, `ink=${back}`);
  await drag([260, 210], [820, 390]);   // undo drops the selection: marquee both again
  await p.keyboard.press('Delete'); await sleep(450);
  const gone = await ink(250, 200, 850, 650);
  ok('Delete removes the whole selection', gone === 0, `ink=${gone}`);
  await ctx.close();
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false); }
await finish(browser);
