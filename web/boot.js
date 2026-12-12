import init, { start } from './page.js';
init().then(start, () => { document.getElementById('needsWasm').hidden = false; });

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
