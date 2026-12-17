import init, { start, history_row, history_diff } from './page.js';
// something to look at from the first moment until the board is ready (app.css takes it away)
document.getElementById('loading').hidden = false;
// where a cold load's time goes, beside the page's own "join:" lines
const loaded = () => {
  const at = (n) => Math.round((performance.getEntriesByType('resource').find((e) => e.name.endsWith(n)) || {}).responseEnd || 0);
  const nav = performance.getEntriesByType('navigation')[0];
  console.log(`join: html ${Math.round(nav ? nav.responseEnd : 0)} ms, page.js ${at('/page.js')} ms, wasm fetched ${at('/page_bg.wasm')} ms, instantiated ${Math.round(performance.now())} ms`);
};
init().then(() => { loaded(); const t = performance.now(); start(); console.log(`join: start() ran ${Math.round(performance.now() - t)} ms`); }, () => { document.getElementById('needsWasm').hidden = false; });

// The board owner's Agent access menu. The relay sends {"t":"adm"} to the owner alone; every
// other frame here is an answer to one this menu asked for, and the relay refuses them all from
// anyone else, so this file only shows and asks. Text goes in with textContent, never as markup.
(() => {
  const $ = (id) => document.getElementById(id);
  const btn = $('agentBtn'), panel = $('agentPanel'), on = $('agentOn'), info = $('agentInfo');
  const wait = $('agentWait'), list = $('agentList'), code = $('agentCode'), msg = $('agentMsg');
  let timer = null;
  const send = (o) => {
    const ws = window.wbAgentWs;
    if (ws && ws.readyState === 1) ws.send(JSON.stringify(o));
  };
  const ask = () => send({ t: 'agl' });
  const age = (s) => (s < 90 ? s + ' s' : Math.round(s / 60) + ' min');
  const opened = () => !panel.hidden;
  const show = (open) => {
    panel.hidden = !open;
    btn.setAttribute('aria-expanded', String(open));
    clearInterval(timer);
    if (open) { ask(); timer = setInterval(ask, 10000); }
  };
  const row = (r) => {
    const li = document.createElement('li');
    const t = document.createElement('span');
    t.textContent = `${r.n || 'a Claude'} · ${r.ip || '?'} · ${age(r.age | 0)}`;
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = 'Turn away';
    b.addEventListener('click', () => { send({ t: 'agr', id: r.id }); ask(); });
    li.append(t, b);
    return li;
  };
  const view = (isOn, sessions, rows, handle) => {
    on.checked = isOn;
    wait.hidden = !isOn;
    info.textContent = isOn
      ? `On. Handle: ${handle}. Signed in now: ${sessions | 0}.`
      : 'Off: no Claude can ask to join.';
    list.replaceChildren(...rows.map(row));
  };
  let handle = '';
  window.wbAgentIn = (text) => {
    let m;
    try { m = JSON.parse(text); } catch { return; }
    if (m.t === 'adm') { btn.hidden = false; return; }
    if (m.t === 'ag') { handle = m.h || ''; view(!!m.on, 0, [], handle); if (m.on) ask(); return; }
    if (m.t === 'agl') { handle = m.h || ''; view(!!m.on, m.s, Array.isArray(m.a) ? m.a : [], handle); return; }
    if (m.t === 'aga') {
      msg.textContent = m.ok ? 'Approved.' : ({ locked: 'Too many wrong codes. Wait a minute.', full: 'No room for another Claude.', off: 'Agent access is off.' }[m.why] || 'No Claude is showing that code.');
      if (m.ok) code.value = '';
      ask();
      return;
    }
    if (m.t === 'ago') { msg.textContent = 'Every Claude signed out.'; ask(); }
  };
  btn.addEventListener('click', () => show(!opened()));
  $('agentClose').addEventListener('click', () => show(false));
  on.addEventListener('change', () => send({ t: 'ag', on: on.checked }));
  $('agentApprove').addEventListener('click', () => {
    msg.textContent = '';
    if (code.value.trim()) send({ t: 'aga', code: code.value.trim(), edit: $('agentRole').value === 'edit' });
  });
  $('agentOut').addEventListener('click', () => send({ t: 'ago' }));
})();

// The History panel: named snapshots of this board and going back to one. The relay keeps them
// (POST /api/history) and only answers a board's edit link on a local relay, so the button stays
// hidden everywhere else. The line of text for each row comes from the page's own code
// (history_row, history_diff); this file only shows it, with textContent, never as markup.
(() => {
  const $ = (id) => document.getElementById(id);
  const m = /^\/b\/([^/]+)\/?$/.exec(location.pathname);
  if (!m) return;
  const edit = decodeURIComponent(m[1]);
  const btn = $('histBtn'), panel = $('histPanel'), list = $('histList'), msg = $('histMsg'), name = $('histName');
  const call = (o) =>
    fetch('/api/history', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ edit, ...o }) })
      .then((r) => (r.ok ? r.json() : null), () => null);
  let rows = [];
  const draw = () => {
    const now = Date.now() / 1000;
    list.replaceChildren(...rows.slice().reverse().map((s, i, all) => {
      const li = document.createElement('li');
      const t = document.createElement('span');
      t.textContent = history_row(JSON.stringify(s), now);
      const d = document.createElement('span');
      d.className = 'diff';
      const prev = all[i + 1];
      if (prev && i < 20) {
        d.textContent = 'since #' + prev.id + ': ...';
        call({ op: 'diff', from: prev.id, to: s.id }).then((r) => {
          if (r && r.ok) d.textContent = 'since #' + prev.id + ': ' + history_diff(JSON.stringify(r.diff));
        });
      }
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = 'Restore';
      b.addEventListener('click', () => {
        if (!confirm('Put the board back to snapshot #' + s.id + '? What is on it now is kept as a snapshot first.')) return;
        call({ op: 'restore', id: s.id }).then((r) => {
          msg.textContent = r && r.ok ? 'Restored #' + s.id + '. Reconnecting.' : 'Could not restore: ' + ((r && r.error) || 'no answer');
          if (r && r.ok) refresh();
        });
      });
      li.append(t, d, b);
      return li;
    }));
  };
  const refresh = () => call({ op: 'list' }).then((r) => {
    if (!r || !r.ok) return false;
    rows = Array.isArray(r.snapshots) ? r.snapshots : [];
    draw();
    return true;
  });
  const show = (open) => {
    panel.hidden = !open;
    btn.setAttribute('aria-expanded', String(open));
    if (open) refresh();
  };
  btn.addEventListener('click', () => show(panel.hidden));
  $('histClose').addEventListener('click', () => show(false));
  $('histTake').addEventListener('click', () => {
    const n = name.value.trim();
    if (!n) { msg.textContent = 'Give the snapshot a name first.'; return; }
    call({ op: 'take', name: n }).then((r) => {
      msg.textContent = r && r.ok ? 'Kept as "' + n + '".' : 'Not kept: ' + ((r && r.error) || 'no answer');
      if (r && r.ok) { name.value = ''; refresh(); }
    });
  });
  // show the button only when this relay keeps history for this board
  setTimeout(() => refresh().then((ok) => { btn.hidden = !ok; }), 1500);
})();
