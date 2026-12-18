// A-297: the text colour. New text takes the colour picked in the text menu; existing text changes
// colour when selected and another is picked; undo restores it. Read back from the pixels.
import { pw, ok, boot, watch, finish, dominant, sleep, hold } from './lib.mjs';
const browser = await pw.chromium.launch();
const KNOWN = 'A-297-text-colour';
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'text'); await boot(p);
  const near = (c, hex) => !!c && [1, 3, 5].every((i, k) => Math.abs(c.rgb[k] - parseInt(hex.slice(i, i + 2), 16)) <= 40);
  await hold(p, '#textBtn'); await sleep(200);
  await p.click('#textMenu [data-key="tc"][aria-label="red"]'); await sleep(200);
  await p.keyboard.press('Escape');
  await p.click('#textBtn'); await p.mouse.click(500, 400); await sleep(200);
  await p.keyboard.type('HELLO', { delay: 30 }); await p.keyboard.press('Escape'); await sleep(500);
  const red = await dominant(p, 480, 370, 760, 440);
  ok('new text is drawn in the colour picked (red)', near(red, '#dc2626'), JSON.stringify(red), KNOWN);
  await p.click('#selectBtn'); await p.mouse.click(520, 400); await sleep(250);
  await p.click('#styleBtn'); await sleep(200);
  const sw = await p.$('#styleMenu [data-key="tc"][aria-label="green"], #textMenu [data-key="tc"][aria-label="green"]');
  if (sw) await sw.click().catch(() => {});
  await sleep(500);
  const green = await dominant(p, 480, 370, 760, 440);
  ok('existing text changes to green when selected and recoloured', near(green, '#16a34a'), JSON.stringify(green), KNOWN);
  await p.keyboard.press('Escape'); await p.keyboard.press('Control+z'); await sleep(500);
  const back = await dominant(p, 480, 370, 760, 440);
  ok('undo puts the old text colour back', near(back, '#dc2626'), JSON.stringify(back), KNOWN);
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false, '', KNOWN); }
await finish(browser);
