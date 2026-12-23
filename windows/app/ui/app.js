// SPDX-License-Identifier: GPL-3.0-only
// Panelin5K flyout core. Sections (ui/sections/<id>.html + <id>.js) register with P5K.section(id, {init, render, onEvent}).
// Engine events arrive as P5K.onEvent(obj); commands go back with P5K.cmd(name, {args}) (the engine's command set) and
// P5K.ui(name, {args}) (the app: resize, hide, open, login, quit).
(function () {
  const P5K = window.P5K = {
    state: {}, receivers: [], adapters: [], peers: [], settings: {}, stats: null, app: {}, pairing: null,
    _sections: [], _roots: {},
    section(id, impl) { P5K._sections.push({ id, impl }); },
    send(msg) { if (window.ipc) window.ipc.postMessage(JSON.stringify(msg)); },
    cmd(cmd, args) { P5K.send(Object.assign({ cmd }, args || {})); },
    ui(ui, args) { P5K.send(Object.assign({ ui }, args || {})); },
    // helpers for sections
    el(tag, props, ...kids) {
      const e = document.createElement(tag);
      for (const [k, v] of Object.entries(props || {})) {
        if (k === 'class') e.className = v; else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
        else if (v !== false && v != null) e.setAttribute(k, v === true ? '' : v);
      }
      for (const kid of kids.flat()) if (kid != null && kid !== false) e.append(kid.nodeType ? kid : document.createTextNode(kid));
      return e;
    },
    // Small line icons (24x24 viewBox, currentColor).
    icon(name, size) {
      const paths = {
        pc: '<rect x="3" y="4" width="18" height="12" rx="1.5"/><path d="M2 20h20M9 16v4M15 16v4"/>',
        display: '<rect x="2.5" y="3.5" width="19" height="13" rx="1.5"/><path d="M8 20.5h8M12 16.5v4"/>',
        folder: '<path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h4l2 2.5h9A1.5 1.5 0 0 1 21 9v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18z"/>',
        sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2.5M12 19v2.5M2.5 12H5M19 12h2.5M5.3 5.3l1.8 1.8M16.9 16.9l1.8 1.8M5.3 18.7l1.8-1.8M16.9 7.1l1.8-1.8"/>',
        speaker: '<path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4z"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11"/>',
        mute: '<path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4z"/><path d="M16 9.5l5 5M21 9.5l-5 5"/>',
        keyboard: '<rect x="2.5" y="6" width="19" height="12" rx="1.5"/><path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7 14.5h10"/>',
        heart: '<path d="M12 20s-7.5-4.6-7.5-10.2A4.3 4.3 0 0 1 12 7.4a4.3 4.3 0 0 1 7.5 2.4C19.500 15.400 12 20 12 20z"/>',
        gear: '<circle cx="12" cy="12" r="3"/><path d="M12 2.5l1.6 2.6 3-.6.9 2.9 2.9.9-.6 3L22 12l-2.2 1.7.6 3-2.9.9-.9 2.9-3-.6L12 21.500l-1.600-2.600-3 .6-.9-2.900-2.900-.9.6-3L2 12l2.200-1.700-.6-3 2.900-.9.9-2.900 3 .6z"/>',
        power: '<path d="M12 3v9M6.5 6.500a8 8 0 1 0 11 0"/>',
      };
      const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      svg.setAttribute('viewBox', '0 0 24 24'); svg.setAttribute('width', size || 18); svg.setAttribute('height', size || 18);
      svg.setAttribute('fill', 'none'); svg.setAttribute('stroke', 'currentColor'); svg.setAttribute('stroke-width', '1.6');
      svg.setAttribute('stroke-linecap', 'round'); svg.setAttribute('stroke-linejoin', 'round'); svg.classList.add('icon');
      svg.innerHTML = paths[name] || '';
      return svg;
    },
    checkbox(id, label, checked, onchange, disabled) {
      const i = P5K.el('input', { type: 'checkbox', id, disabled: !!disabled });
      i.checked = !!checked; i.addEventListener('change', () => onchange(i.checked));
      return P5K.el('label', { class: 'check', for: id }, i, P5K.el('span', {}, label));
    },
    switchEl(checked, onchange, disabled) {
      const i = P5K.el('input', { type: 'checkbox', disabled: !!disabled });
      i.checked = !!checked; i.addEventListener('change', () => onchange(i.checked));
      return P5K.el('label', { class: 'switch' }, i, P5K.el('i'));
    },
    toast(msg) {
      const t = P5K.el('div', { class: 'toast wrap' }, msg);
      document.body.append(t); setTimeout(() => t.remove(), 4500);
    },
    render() {
      for (const s of P5K._sections) { try { s.impl.render && s.impl.render(P5K, P5K._roots[s.id]); } catch (e) { console.error(s.id, e); } }
      P5K._fit();
    },
    onEvent(ev) {
      switch (ev.event) {
        case 'state': P5K.state = ev; break;
        case 'receivers': P5K.receivers = ev.receivers; P5K.adapters = ev.adapters; P5K.scanError = ev.error; break;
        case 'peers': P5K.peers = ev.peers; break;
        case 'settings': P5K.settings = ev; break;
        case 'stats': P5K.stats = ev; break;
        case 'pairing': P5K.pairing = ev; break;
        case 'app': P5K.app = ev; if (ev.backdrop) document.documentElement.dataset.backdrop = ev.backdrop; if (ev.theme) document.documentElement.dataset.theme = ev.theme; break;
        case 'update': P5K.app = Object.assign({}, P5K.app, { update: ev }); break;
        case 'reply': if (ev.reply && ev.reply.ok === false) P5K.toast(ev.reply.error || 'That did not work.'); break;
        case 'error': P5K.toast(ev.message || 'Something went wrong.'); break;
        case 'shown': break;
      }
      if (ev.event === 'state' && ev.state !== 'connected') P5K.stats = null;
      for (const s of P5K._sections) { try { s.impl.onEvent && s.impl.onEvent(ev, P5K, P5K._roots[s.id]); } catch (e) { console.error(s.id, e); } }
      P5K.render();
    },
    _fit() {
      const h = Math.ceil(document.getElementById('app').getBoundingClientRect().height);
      if (h !== P5K._h) { P5K._h = h; P5K.ui('resize', { height: h }); }
    },
    start() {
      for (const s of P5K._sections) {
        const root = document.getElementById('sec-' + s.id) || document.getElementById('app');
        P5K._roots[s.id] = root;
        try { s.impl.init && s.impl.init(P5K, root); } catch (e) { console.error(s.id, e); }
      }
      new ResizeObserver(() => P5K._fit()).observe(document.getElementById('app'));
      document.addEventListener('keydown', (e) => { if (e.key === 'Escape') P5K.ui('hide'); });
      document.addEventListener('contextmenu', (e) => e.preventDefault());
      P5K.ui('ready');
    },
  };
})();
