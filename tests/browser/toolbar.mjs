// the toolbar is never blank (A-142): drawn before the board answers, tools shown for an
// editor, dimmed with "view only" for a viewer, and still drawn when the socket never opens.
import { createRequire } from 'module';
const { chromium } = createRequire(import.meta.url)((process.env.NODE_PATH ? process.env.NODE_PATH + '/' : '') + 'playwright-core');
const BASE = process.argv[2] || 'http://127.0.0.1:8799';
const res = [];
const ok = (name, cond, extra = '') => { res.push(`${cond ? 'PASS' : 'FAIL'} ${name}${extra ? ' ' + extra : ''}`); };
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
// what a visitor can see of the bar: drawn, and how many tools are laid out and how dim
const bar = (p) => p.evaluate(() => {
  const b = document.getElementById('bar'); const r = b.getBoundingClientRect();
  const tools = [...b.querySelectorAll('.tools:not([hidden])')].filter(e => getComputedStyle(e).display !== 'none');
  const t = tools[0] ? getComputedStyle(tools[0]) : null;
  return { shown: getComputedStyle(b).visibility !== 'hidden' && r.width > 0 && r.height > 0, tools: tools.length,
    opacity: t ? Number(t.opacity) : 0, reach: t ? t.pointerEvents : '', edit: document.body.classList.contains('edit'),
    status: (document.querySelector('#status span') || {}).textContent || '' };
});
const mk = async () => (await fetch(BASE + '/api/boards', { method: 'POST' })).json();

const browser = await chromium.launch();
try {
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const keys = await mk();

  // an editor: tools shown and live
  const e = await ctx.newPage();
  await e.goto(BASE + '/b/' + keys.edit);
  await e.waitForSelector('body.edit', { state: 'attached', timeout: 8000 }).catch(() => {});
  const be = await bar(e);
  ok('editor sees the bar and its tools, usable', be.shown && be.tools > 5 && be.opacity === 1 && be.reach !== 'none' && be.edit, JSON.stringify(be));

  // a viewer: bar drawn, tools dimmed and out of reach, and it says so
  const v = await ctx.newPage();
  await v.goto(BASE + '/b/' + keys.view);
  await v.waitForSelector('body.ready', { state: 'attached', timeout: 8000 }).catch(() => {});
  const bv = await bar(v);
  ok('viewer sees the bar with the tools dimmed, not a blank bar', bv.shown && bv.tools > 5 && bv.opacity < 1 && bv.reach === 'none' && !bv.edit, JSON.stringify(bv));
  ok('viewer is told it is view only', /view only/.test(bv.status), bv.status);
  // pointer-events does not stop the keyboard: the viewer's tools must also be inert (no Tab, no Enter)
  const inertV = await v.evaluate(() => [...document.querySelectorAll('#bar .tools')].every((t) => t.inert));
  ok('viewer tools are inert, so Tab and Enter cannot reach them', inertV, String(inertV));
  const inertE = await e.evaluate(() => [...document.querySelectorAll('#bar .tools')].every((t) => !t.inert));
  ok('editor tools are not inert', inertE, String(inertE));

  // the socket never opens: the bar is still drawn, the tools are out of reach, and it says it is connecting
  const d = await ctx.newPage();
  await d.routeWebSocket(/\/ws|\/b\//, () => {}).catch(() => {});
  await d.goto(BASE + '/b/' + keys.edit);
  await sleep(1500);
  const bd = await bar(d);
  ok('with no answer the bar is still drawn, tools out of reach', bd.shown && bd.tools > 5 && bd.reach === 'none' && !bd.edit, JSON.stringify(bd));
  ok('with no answer it says connecting', /connect/i.test(bd.status), bd.status);
} catch (e) {
  res.push('FAIL harness: ' + e.stack);
} finally {
  await browser.close();
}
console.log(res.join('\n'));
process.exit(res.some(r => r.startsWith('FAIL')) ? 1 : 0);
