// SPDX-License-Identifier: GPL-3.0-only
// The session card (the macOS panel's SessionCard, StreamingCard, PairingView, FilesOnlyCard, DisplaySetup, RemoteInputRow).
// Engine events used: `state`, `stats` (updates, bytes, e2e_ms_p50, refresh_hz, ...), `levels` (brightness, volume, muted),
// `pairing`, `files` (progress). The stats badges are refresh / updates/s / latency (frames) / link; milliseconds and the
// other numbers appear only in debug mode (P5K_DEBUG=1 in the environment of Panelin5K.exe).
P5K.section('session', {
  init(P, root) {
    const q = (id) => root.querySelector(id);
    root._lat = new P5KLatency.Rolling();
    root._tr = new Map();      // "u:name" / "d:name" -> {name, done, total, incoming, at}
    root._lv = { brightness: null, volume: null, muted: false };
    root._code = ''; root._dismissed = null;
    q('#ss-cancel').addEventListener('click', () => P.cmd('disconnect'));
    q('#ss-disc').addEventListener('click', () => P.cmd('disconnect'));
    q('#ss-f-disc').addEventListener('click', () => P.cmd('disconnect'));
    q('#ss-f-show').addEventListener('click', () => P.ui('open_folder'));
    q('#ss-dismiss').addEventListener('click', () => { root._dismissed = P.state.state + '|' + (P.state.detail || ''); P.render(); });
    // pickers: the engine applies the choice to Windows and saves it for this receiver; the next `display` event confirms it
    q('#ss-res').addEventListener('change', (e) => P.cmd('resolution', { value: e.target.value }));
    q('#ss-pos').addEventListener('change', (e) => P.cmd('position', { value: e.target.value }));
    q('#ss-dispset').addEventListener('click', () => P.ui('open', { what: 'display_settings' }));
    // icon rows
    q('#ss-icons').append(P.icon('pc', 24), P.el('i', { class: 'bar' }), P.icon('display', 24));
    q('#ss-f-icons').append(P.icon('pc', 24), P.el('i', { class: 'bar' }), P.icon('folder', 24));
    q('#ss-bri-icon').append(P.icon('sun', 18));
    // pairing
    const inp = q('#ss-code'), go = q('#ss-pair-go');
    const submit = () => { if (inp.value.length === 6) { P.cmd('pair', { code: inp.value }); go.disabled = true; } };
    inp.addEventListener('input', () => { inp.value = inp.value.replace(/\D/g, '').slice(0, 6); root._code = inp.value; go.disabled = inp.value.length !== 6; });
    inp.addEventListener('keydown', (e) => { if (e.key === 'Enter') { submit(); e.stopPropagation(); } });
    go.addEventListener('click', submit);
    q('#ss-pair-cancel').addEventListener('click', () => P.cmd('pair', { code: 'cancel' }));
    // sliders: send while dragging (at most every 60 ms), ignore incoming values until the drag has ended
    const wire = (id, cmd) => {
      const el = q(id); let last = 0, timer = null;
      const send = () => { last = Date.now(); timer = null; P.cmd(cmd, { value: el.value / 100 }); };
      el.addEventListener('input', () => { el._drag = Date.now(); const wait = 60 - (Date.now() - last); if (wait <= 0) send(); else if (!timer) timer = setTimeout(send, wait); });
      el.addEventListener('change', () => { if (timer) clearTimeout(timer); send(); el._drag = Date.now(); });
    };
    wire('#ss-vol', 'volume'); wire('#ss-bri', 'brightness');
    q('#ss-mute').addEventListener('click', () => P.cmd('volume', { mode: root._lv.muted ? 'unmute' : 'mute' }));
    // remote input row
    const inbox = q('#ss-input');
    inbox.append(P.checkbox('ss-inp', "Use the iMac's keyboard and mouse", true, (v) => P.cmd('input', { on: v })),
      P.el('div', { class: 'small wrap', id: 'ss-inp-line' }));
    setInterval(() => { // transfers that stopped reporting disappear
      const now = Date.now(); let gone = false;
      for (const [k, t] of root._tr) if (now - t.at > 5000) { root._tr.delete(k); gone = true; }
      if (gone) P.render();
    }, 1000);
  },
  onEvent(ev, P, root) {
    if (ev.event === 'state' && ev.state !== 'connected') { root._lat.reset(); root._lv = { brightness: null, volume: null, muted: false }; root._tr.clear(); }
    if (ev.event === 'stats') root._lat.add(ev.e2e_ms_p50, Date.now());
    if (ev.event === 'levels') root._lv = ev;
    if (ev.event === 'display') root._disp = ev;
    if (ev.event === 'state' && ev.state !== 'connected') root._disp = null;
    if (ev.event === 'pairing') {
      if (ev.state === 'failed') root._pairMsg = 'That code did not match. Check the digits on the iMac.';
      if (ev.state === 'waiting') { root._pairMsg = ''; root._code = ''; root._focus = true; }
      if (ev.state === 'ok') root._pairMsg = '';
    }
    if (ev.event === 'files') {
      const key = (incoming, name) => (incoming ? 'd:' : 'u:') + name;
      if (ev.kind === 'session' && !ev.active) root._tr.clear();
      else if (ev.kind === 'progress') root._tr.set(key(ev.incoming, ev.name), { name: ev.name, done: ev.done, total: ev.total, incoming: ev.incoming, at: Date.now() });
      else if (ev.kind === 'received') root._tr.delete(key(true, ev.name));
      else if (ev.kind === 'sent' || ev.kind === 'failed') root._tr.delete(key(false, ev.name));
    }
  },
  render(P, root) {
    const q = (id) => root.querySelector(id);
    const s = P.state, st = s.state, name = (s.receiver && s.receiver.name) || 'the receiver';
    const dbg = !!P.app.debug;
    const failedKey = st + '|' + (s.detail || '');
    const failed = st === 'error' && root._dismissed !== failedKey;
    const show = { connecting: st === 'connecting', pair: st === 'pairing', failed, stream: st === 'connected' && !s.files_only, files: st === 'connected' && !!s.files_only };
    for (const k of Object.keys(show)) q('#' + { connecting: 'ss-connecting', pair: 'ss-pair', failed: 'ss-failed', stream: 'ss-stream', files: 'ss-files' }[k]).hidden = !show[k];
    root.hidden = !Object.values(show).some(Boolean);

    if (show.connecting) q('#ss-connecting-text').textContent = 'Connecting to ' + name + '…';
    if (show.failed) q('#ss-failed-text').textContent = (s.receiver && s.receiver.name ? s.receiver.name + ': ' : '') + (s.detail || 'Something went wrong.');
    if (show.pair) {
      q('#ss-pair-title').textContent = 'Pair with ' + (s.pairing || name);
      q('#ss-pair-msg').textContent = root._pairMsg || '';
      if (root._focus) { root._focus = false; const i = q('#ss-code'); i.value = ''; q('#ss-pair-go').disabled = true; setTimeout(() => i.focus(), 50); }
    }

    const prog = (el) => {
      el.replaceChildren();
      for (const t of root._tr.values()) {
        const pct = t.total ? Math.min(100, Math.floor(t.done * 100 / t.total)) : 0;
        el.append(P.el('div', { class: 'prog' },
          P.el('div', { class: 'row between small' }, P.el('span', { class: 'grow', style: 'overflow:hidden;text-overflow:ellipsis;white-space:nowrap' }, (t.incoming ? '↓ ' : '↑ ') + t.name), P.el('span', { class: 'muted' }, pct + '%')),
          P.el('div', { class: 'bar' }, P.el('i', { style: 'width:' + pct + '%' }))));
      }
    };
    if (show.files) { q('#ss-f-name').textContent = name; prog(q('#ss-f-prog')); }
    if (!show.stream) return;

    const d = s.display || {}, stt = P.stats;
    q('#ss-name').textContent = name;
    q('#ss-mode').textContent = d.w ? d.w + '×' + d.h + ' @ ' + d.hz + ' Hz · Thunderbolt' : 'Thunderbolt';
    const lat = root._lat.last, loc = navigator.language;
    const badges = [
      ['refresh', (stt && typeof stt.refresh_hz === 'number' ? Math.round(stt.refresh_hz) : d.hz) + ' Hz'],
      ['updates/s', stt ? String(stt.updates ?? Math.round(stt.fps || 0)) : '–'],
      ['latency', lat == null ? '–' : P5KLatency.text(lat, loc)],
    ];
    if (dbg) badges.push(['latency ms', lat == null ? '–' : lat.toFixed(1) + ' ms']);
    badges.push(['link', stt ? ((stt.bytes != null ? stt.bytes * 8 / 1e9 : (stt.gbit_s || 0))).toFixed(1) + ' Gb/s' : '–']);
    q('#ss-badges').replaceChildren(...badges.map(([t, v]) => P.el('div', { class: 'badge2' }, P.el('b', {}, v), P.el('span', {}, t))));
    const dl = q('#ss-debug'); dl.hidden = !dbg || !stt;
    if (dbg && stt) { const n = (v, k) => (typeof v === 'number' ? v.toFixed(k) : '–'); dl.textContent = 'debug: ' + n(stt.fps, 0) + ' fps · e2e p50 ' + n(stt.e2e_ms_p50, 1) + ' / p95 ' + n(stt.e2e_ms_p95, 1) + ' ms · encode ' + n(stt.encode_ms_p50, 1) + ' ms · stalls ' + (stt.stalls ?? 0); }

    // display setup (the iMac sets the size; this PC extends its desktop to it)
    const disp = root._disp || {}, res = q('#ss-res'), pos = q('#ss-pos');
    const POS = { right: 'Right of this PC’s screen', left: 'Left of this PC’s screen', above: 'Above this PC’s screen', below: 'Below this PC’s screen' };
    const fill = (sel, items, cur) => {
      const key = items.map((i) => i[0]).join('|') + '#' + (cur || '');
      if (sel._k === key) return;
      sel._k = key;
      sel.replaceChildren(...(cur && !items.some((i) => i[0] === cur) ? [P.el('option', { value: '' }, 'Custom')] : []),
        ...items.map(([v, l]) => P.el('option', { value: v }, l)));
      sel.value = cur && items.some((i) => i[0] === cur) ? cur : '';
      sel.disabled = !items.length;
    };
    fill(res, (disp.resolutions || []).map((o) => [o.id, o.label]), disp.resolution);
    fill(pos, (disp.positions || []).map((p) => [p, POS[p] || p]), disp.position);

    // brightness and volume appear only when the receiver reports them
    const lv = root._lv;
    const set = (id, v) => { const el = q(id); if (!el._drag || Date.now() - el._drag > 800) el.value = v == null ? 0 : Math.round(v * 100); };
    q('#ss-bri-row').hidden = lv.brightness == null; set('#ss-bri', lv.brightness);
    q('#ss-vol-row').hidden = lv.volume == null; set('#ss-vol', lv.volume);
    const mute = q('#ss-mute'); const mk = lv.muted ? 'mute' : 'speaker';
    if (mute._k !== mk) { mute._k = mk; mute.replaceChildren(P.icon(mk, 18)); mute.title = lv.muted ? 'Unmute' : 'Mute'; }

    // the iMac's keyboard and mouse
    const info = s.input_info || {}, inbox = q('#ss-input');
    inbox.hidden = !info.supported;
    if (info.supported) {
      const on = s.input !== false, cb = inbox.querySelector('input');
      if (cb.checked !== on) cb.checked = on;
      const line = q('#ss-inp-line');
      if (!on) { line.hidden = true; }
      else {
        line.hidden = false;
        if (info.reach === 'secure') { line.className = 'small warn wrap'; line.textContent = 'Paused: a Windows security screen (UAC, lock screen, Ctrl+Alt+Del) is showing. Use this PC’s own keyboard.'; }
        else if (info.reach === 'elevated') { line.className = 'small warn wrap'; line.textContent = 'The window in front runs as administrator, so the iMac cannot type into it.'; }
        else if (info.active) { line.className = 'small ok wrap'; line.textContent = 'The iMac\'s keyboard and mouse are controlling this PC'; }
        else { line.className = 'small muted wrap'; line.textContent = 'On the iMac, press Ctrl+Alt+Shift+Esc to take control.'; }
      }
    }
    prog(q('#ss-prog'));
  },
});
