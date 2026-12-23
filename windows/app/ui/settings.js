// SPDX-License-Identifier: GPL-3.0-only
// The Settings window: General (settings and the setup checks), the setup guide (one step per page, like the Mac's), About
// and the third-party notices. Uses the flyout's helpers from app.js (P5K.el, icon, checkbox, cmd, ui); the engine's events
// and the app's `checks`, `app` and `view` events are the only data.
(function () {
  const el = P5K.el;
  const S = { settings: {}, peers: [], receivers: [], adapters: [], app: {}, steps: [], needsAttention: false,
    view: 'general', page: 0, msg: null, notices: null };
  let timer = null;

  const MARKS = {
    done: '<circle cx="12" cy="12" r="9.5"/><path d="M7.5 12.5l3 3 6-6.5"/>',
    todo: '<circle cx="12" cy="12" r="9.5"/><path d="M12 7v6.5M12 16.5v.01"/>',
    optional: '<circle cx="12" cy="12" r="9.5"/>',
    waiting: '<circle cx="12" cy="12" r="9.5"/><path d="M12 7v5l3 2"/>',
    unavailable: '<circle cx="12" cy="12" r="9.5"/><path d="M7.5 12h9"/>',
  };
  function mark(state) {
    const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    s.setAttribute('viewBox', '0 0 24 24'); s.setAttribute('fill', 'none'); s.setAttribute('stroke', 'currentColor');
    s.setAttribute('stroke-width', '1.7'); s.setAttribute('stroke-linecap', 'round'); s.setAttribute('stroke-linejoin', 'round');
    s.setAttribute('class', 'mark ' + state); s.innerHTML = MARKS[state] || MARKS.optional;
    return s;
  }

  const POSITIONS = { left: 'Left of the main screen', right: 'Right of the main screen', above: 'Above the main screen', below: 'Below the main screen' };
  const name = (id) => { const p = S.peers.find((x) => x.id === id) || S.receivers.find((x) => x.id === id); return (p && p.name) || 'iMac'; };

  function copy(text) {
    const t = el('textarea', { style: 'position:fixed;opacity:0' }); t.value = text; document.body.append(t); t.select();
    try { document.execCommand('copy'); P5K.toast('Copied.'); } catch (e) { /* the text is selectable anyway */ }
    t.remove();
  }

  // What a step's Fix button does.
  function perform(step) {
    const a = step.action; if (!a) return;
    S.msg = null;
    if (a.kind === 'url') P5K.ui('open', { what: 'url', url: a.arg });
    else if (a.kind === 'cmd') { P5K.send(a.arg); setTimeout(() => P5K.ui('checks'), 600); }
    else if (a.kind === 'login') { P5K.ui('login', { on: !!a.arg }); setTimeout(() => P5K.ui('checks'), 400); }
    else if (a.kind === 'message') S.msg = { id: step.id, text: a.hint, command: a.command };
    render();
  }

  function stepRow(step, large) {
    const a = step.action;
    const fix = a && el('button', { class: step.needs_attention ? 'primary' : '', onclick: () => perform(step) }, (!large && step.needs_attention ? 'Fix: ' : '') + a.label);
    const m = S.msg && S.msg.id === step.id && S.msg;
    return el('div', { class: 'step' + (large ? ' large' : '') },
      mark(step.state),
      el('div', { class: 'body' },
        el('div', { class: 'row' }, el('span', { class: 'title' }, step.title), step.needs_attention && !large && el('span', { class: 'tag' }, 'Needs attention')),
        el('div', { class: 'detail wrap' }, step.detail),
        fix && el('div', { class: 'row' }, fix),
        m && el('div', { class: 'col' }, el('div', { class: 'hint wrap' }, m.text),
          m.command && el('pre', { class: 'cmd' }, m.command),
          m.command && el('div', { class: 'row' }, el('button', { class: 'small', onclick: () => copy(m.command) }, 'Copy')))));
  }

  const group = (title, ...kids) => el('section', { class: 'group' }, el('h2', {}, title), ...kids);
  const card = (...kids) => el('div', { class: 'card' }, ...kids);

  // ---- General ----
  function general() {
    const st = S.settings, on = (k) => st[k] !== false;
    const out = [];
    if (S.needsAttention) {
      out.push(el('div', { class: 'card attn row between' }, el('span', {}, 'Something needs attention before Panelin5K can show the PC on the iMac.'),
        el('button', { class: 'primary', onclick: () => open('guide', 0) }, 'Open Setup Guide')));
    }
    out.push(group('General', card(
      P5K.checkbox('s-login', 'Start with Windows', !!S.app.launch_at_login, (v) => P5K.ui('login', { on: v })),
      P5K.checkbox('s-auto', 'Connect automatically', on('auto_connect'), (v) => P5K.cmd('autoconnect', { on: v })))));
    out.push(updates());

    const ids = [...new Set([...S.peers.map((p) => p.id), ...Object.keys(st.receivers || {})])];
    out.push(group('Display', card(
      ...(ids.length ? ids.map((id) => { const r = (st.receivers || {})[id] || {};
        return el('div', { class: 'row between' }, el('span', {}, name(id)),
          el('span', { class: 'small muted' }, (r.resolution ? r.resolution.replace('x', '×') : 'Native size') + ' · ' + (POSITIONS[r.position] || 'Position chosen by Windows'))); })
        : [el('div', { class: 'small muted wrap' }, 'No iMac paired yet.')]),
      el('div', { class: 'small muted wrap' }, 'Resolution and position are chosen per iMac in the Panelin5K panel while it is connected.'),
      el('div', { class: 'row' }, el('button', { class: 'small', onclick: () => P5K.ui('open', { what: 'display_settings' }) }, 'Windows display settings…')))));

    out.push(group('Sound', card(P5K.checkbox('s-sound', 'Sound on the iMac', on('sound'), (v) => P5K.cmd('sound', { on: v })))));
    out.push(group('Input', card(
      P5K.checkbox('s-input', "Use the iMac's keyboard and mouse", on('input'), (v) => P5K.cmd('input', { on: v })),
      el('div', { class: 'small muted wrap sub' }, 'On the iMac, press Ctrl+Alt+Shift+Esc to take control.'))));

    const files = on('files');
    out.push(group('File exchange', card(
      P5K.checkbox('s-files', 'File exchange', files, (v) => P5K.cmd('files', { on: v })),
      files && el('div', { class: 'small muted wrap sub' }, 'Files you drop in the Panelin5K Drop folder appear in the iMac\'s, and the other way round.'),
      files && el('div', { class: 'path sub' }, st.files_root || ''),
      files && el('div', { class: 'row sub' },
        el('button', { class: 'small', onclick: () => P5K.ui('open_folder'), disabled: !st.files_root }, 'Show'),
        el('button', { class: 'small', onclick: () => P5K.ui('pick_folder') }, 'Change…'),
        st.files_folder && el('button', { class: 'small', onclick: () => P5K.cmd('files', { args: ['folder', 'default'] }) }, 'Default')))));

    out.push(group('Paired receivers', card(...(S.peers.length ? S.peers.map((p) =>
      el('div', { class: 'row between' }, el('span', {}, p.name || p.id),
        el('button', { class: 'small', title: 'Forget this pairing', onclick: () => P5K.cmd('forget', { id: p.id }) }, 'Forget')))
      : [el('div', { class: 'small muted' }, 'None. The first time you connect, the iMac shows a 6-digit code.')]))));

    out.push(group('Setup', card(...S.steps.map((s) => stepRow(s, false)),
      el('div', { class: 'row' }, el('button', { onclick: () => open('guide', 0) }, 'Open Setup Guide')))));

    out.push(group('Advanced', card(
      el('div', { class: 'row between' }, el('span', {}, 'Interface'), el('span', { class: 'small muted wrap' }, S.adapters.length ? S.adapters.join(', ') : 'none found')),
      el('div', { class: 'row' }, el('button', { class: 'small', onclick: () => P5K.ui('open', { what: 'logs' }) }, 'Open log folder')))));
    return out;
  }

  // ---- Updates ----
  function updates() {
    const u = (S.app && S.app.update) || { enabled: true };
    return group('Updates', card(
      P5K.checkbox('s-update', 'Check for updates once a day', u.enabled !== false, (v) => P5K.ui('update_check', { on: v })),
      u.enabled !== false && (u.available
        ? el('div', { class: 'row between' }, el('span', { class: 'wrap' }, 'Update available: ' + u.version + ' (this is ' + u.current + ')'),
            u.url && el('button', { class: 'small primary', onclick: () => P5K.ui('open', { what: 'update' }) }, 'Download page'))
        : el('div', { class: 'small muted wrap sub' }, 'Panelin5K ' + (u.current || '') + (u.last_check ? ' is up to date.' : '. Not checked yet.'))),
      el('div', { class: 'small muted wrap sub' }, 'Only asks for the newest version number. It never downloads or installs anything by itself.')));
  }

  // ---- Guide ----
  function guide() {
    const n = S.steps.length;
    if (!n) return [el('div', { class: 'muted' }, 'Checking this PC…')];
    S.page = Math.min(Math.max(S.page, 0), n - 1);
    return [stepRow(S.steps[S.page], true)];
  }

  // ---- About ----
  function about() {
    const a = S.app.about || {};
    const link = (txt, what) => el('button', { class: 'link', onclick: () => P5K.ui('open', { what }) }, txt);
    return [
      el('div', { class: 'about' }, el('div', { class: 'logo' }, P5K.icon('display', 38)), el('h1', {}, 'Panelin5K'),
        el('div', { class: 'muted' }, 'Windows sender for the 5K iMac')),
      card(el('div', { class: 'kv' },
        el('div', {}, 'Version'), el('div', {}, a.version || ''),
        el('div', {}, 'Edition'), el('div', {}, a.edition || ''),
        el('div', {}, 'Licence'), el('div', {}, a.license || ''),
        el('div', {}, 'Source'), el('div', {}, link(a.source_url || '', 'source')))),
      card(el('div', { class: 'row between' }, el('div', { class: 'col' }, el('span', {}, 'Third-party notices'),
        el('span', { class: 'small muted' }, 'Open-source components, and the display driver\'s Microsoft Public License')),
        el('button', { onclick: () => open('notices') }, 'Show…'))),
      S.app.asks_for_donation && el('div', { class: 'small-print' }, link('Support Panelin5K on Ko-fi', 'support')),
      el('div', { class: 'small-print wrap' }, 'Panelin5K is an independent project, not affiliated with or endorsed by Microsoft or Apple. Windows is a trademark of Microsoft Corporation; Apple, Mac and iMac are trademarks of Apple Inc.; Thunderbolt is a trademark of Intel Corporation.'),
    ];
  }

  function notices() {
    if (S.notices === null) {
      S.notices = 'Loading…';
      fetch('/notices.txt').then((r) => r.text()).then((t) => { S.notices = t; render(); }).catch(() => { S.notices = 'The notices could not be loaded.'; render(); });
    }
    return [el('h1', {}, 'Third-party notices'), el('pre', { class: 'notices' }, S.notices)];
  }

  function open(view, page) {
    S.view = view; S.page = page || 0; S.msg = null;
    if (view === 'guide') P5K.ui('checks');
    render(true);
  }

  // ---- frame ----
  function render(top) {
    const v = document.getElementById('view'), keep = v.scrollTop;
    const tabs = (S.view === 'general' || S.view === 'about');
    document.title = S.view === 'guide' ? 'Set Up Panelin5K' : 'Panelin5K Settings';
    document.getElementById('top').replaceChildren(...(
      tabs ? [el('div', { class: 'tabs' }, ['general', 'about'].map((t) => el('button', { class: S.view === t ? 'on' : '', onclick: () => open(t) }, t === 'general' ? 'General' : 'About'))), el('span')]
      : S.view === 'guide' ? [el('h1', {}, 'Set up Panelin5K'), el('span', { class: 'muted' }, S.steps.length ? 'Step ' + (S.page + 1) + ' of ' + S.steps.length : '')]
      : []));
    const body = S.view === 'guide' ? guide() : S.view === 'about' ? about() : S.view === 'notices' ? notices() : general();
    v.replaceChildren(...body.filter(Boolean));
    v.scrollTop = top ? 0 : keep;
    const b = [];
    if (S.view === 'guide') {
      const st = S.steps[S.page], last = S.page >= S.steps.length - 1;
      if (S.page > 0) b.push(el('button', { onclick: () => { S.page--; S.msg = null; render(true); } }, 'Back'));
      b.push(el('span', { style: 'flex:1' }));
      if (last) b.push(el('button', { class: 'primary', onclick: () => { S.view = 'general'; P5K.ui('guide_done'); render(true); } }, 'Done'));
      else if (st) b.push(el('button', { class: 'primary', onclick: () => { S.page++; S.msg = null; render(true); } }, st.required && st.state === 'todo' ? 'Skip' : 'Continue'));
    } else if (S.view === 'notices') {
      b.push(el('button', { onclick: () => open('about') }, 'Back'));
    } else {
      b.push(el('button', { class: 'primary', onclick: () => P5K.ui('hide') }, 'Close'));
    }
    document.getElementById('bottom').replaceChildren(...b);
  }

  P5K._fit = () => {};
  P5K.onEvent = (ev) => {
    switch (ev.event) {
      case 'settings': S.settings = ev; break;
      case 'peers': S.peers = ev.peers; break;
      case 'receivers': S.receivers = ev.receivers; S.adapters = ev.adapters || []; break;
      case 'app': S.app = ev; if (ev.backdrop) document.documentElement.dataset.backdrop = ev.backdrop; if (ev.theme) document.documentElement.dataset.theme = ev.theme; break;
      case 'checks': { const k = JSON.stringify(ev); if (k === S._k) return; S._k = k; S.steps = ev.steps; S.needsAttention = ev.needs_attention; break; }
      case 'view': S.view = ev.view; S.page = ev.page || 0; S.msg = null; if (S.view === 'guide' || S.view === 'general') P5K.ui('checks'); render(true); return;
      case 'update': S.app = Object.assign({}, S.app, { update: ev }); break;
      case 'reply': if (ev.reply && ev.reply.ok === false) P5K.toast(ev.reply.error || 'That did not work.'); return;
      case 'error': P5K.toast(ev.message || 'Something went wrong.'); return;
      default: return;
    }
    render();
  };

  document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && S.view !== 'guide') P5K.ui('hide'); });
  document.addEventListener('contextmenu', (e) => e.preventDefault());
  // like the Mac's window: the checks are read again every two seconds while the window shows them
  timer = setInterval(() => { if (!document.hidden && (S.view === 'general' || S.view === 'guide')) P5K.ui('checks'); }, 2000);
  render();
  P5K.ui('ready');
})();
