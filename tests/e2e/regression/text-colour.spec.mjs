// A-297: the text colour. New text takes the colour picked in the text menu; existing text changes
// colour when selected and another is picked. Read back from the stored board (localStorage wb.local), not pixels.
// Swatches are #textMenu [data-key=tc][data-val=<hex>]; the menu opens on a hold of the text button.
import { pw, ok, boot, watch, finish, sleep, hold } from './lib.mjs';
const browser = await pw.chromium.launch();
const KNOWN = 'A-297-text-colour';
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); watch(p, 'text'); await boot(p);
  const texts = () => p.evaluate(() => { try { return JSON.parse(localStorage.getItem('wb.local') || '{}').a.filter((s) => typeof s.txt === 'string').map((s) => ({ txt: s.txt, c: String(s.c || '').toLowerCase() })); } catch (e) { return []; } });
  // the tab writes the board once it holds its lock: poll the stored board, never a fixed sleep
  const waitText = async (txt, c) => { for (let i = 0; i < 40; i++) { const t = await texts(); if (t.some((x) => x.txt === txt && (!c || x.c === c.toLowerCase()))) return t; await sleep(150); } return texts(); };
  const SW = (v) => `#textMenu [data-key="tc"][data-val="${v}"]`;
  await p.click('#textBtn'); await sleep(100); await hold(p, '#textBtn', 900); await sleep(200);
  const sw = await p.evaluate(() => [...document.querySelectorAll('#textMenu [data-key="tc"]')].map((b) => b.dataset.val).filter((v) => v && v !== 'auto'));
  ok('the text menu offers at least two colours', sw.length >= 2, sw.join(' '));
  const [first, second] = sw;
  if (!first || !second) { await finish(browser); process.exit(0); }
  await p.click(SW(second)); await sleep(150);
  await p.mouse.click(300, 250); await sleep(300);
  await p.keyboard.type('newtext'); await p.keyboard.press('Enter'); await sleep(300);
  let t = await waitText('newtext', second);
  ok('new text takes the colour picked in the text menu', t.some((x) => x.txt === 'newtext' && x.c === second.toLowerCase()), JSON.stringify(t), KNOWN);
  await p.keyboard.press('Escape'); await sleep(100);
  // the text tool is still on after the first word: clicking #textBtn again would open its menu, not place text
  if (!(await p.evaluate(() => document.body.classList.contains('text')))) { await p.click('#textBtn'); await sleep(100); }
  await p.mouse.click(300, 500); await sleep(300);
  await p.keyboard.type('oldtext'); await p.keyboard.press('Enter'); await sleep(300);
  await p.keyboard.press('Escape'); await sleep(100);
  await p.click('#selectBtn').catch(() => {}); await sleep(100);
  await p.mouse.click(310, 505); await sleep(250);
  await p.click('#textBtn'); await sleep(100); await hold(p, '#textBtn', 900); await sleep(200);
  await p.click(SW(first)).catch(() => {}); await sleep(250);
  t = await waitText('oldtext', first);
  ok('selected text changes to the colour picked in the text menu', t.some((x) => x.txt === 'oldtext' && x.c === first.toLowerCase()), JSON.stringify(t), KNOWN);
  await p.click(SW(second)).catch(() => {}); await sleep(250);
  t = await waitText('oldtext', second);
  ok('and changes again to a different colour', t.some((x) => x.txt === 'oldtext' && x.c === second.toLowerCase()), JSON.stringify(t), KNOWN);
  await ctx.close();
} catch (e) { ok('harness: ' + e.message.split('\n')[0], false, '', KNOWN); }
await finish(browser);
