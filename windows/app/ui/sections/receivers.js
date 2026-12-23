// SPDX-License-Identifier: GPL-3.0-only
// Receivers (the macOS panel's ReceiverList): "Connect automatically", one row per free receiver with "Files only" and
// "Connect"/"Busy". The receiver in the session card is not listed again.
P5K.section('receivers', {
  render(P, root) {
    const s = P.state;
    const slot = root.querySelector('#rcv-auto-slot');
    const want = !!s.autoconnect;
    if (slot._v !== want) { slot._v = want; slot.replaceChildren(P.checkbox('rcv-auto', 'Connect automatically', want, (on) => P.cmd('autoconnect', { on }))); }
    const inSession = (r) => r.connected || ((s.state === 'connecting' || s.state === 'pairing') && s.receiver && s.receiver.id === r.id);
    const free = P.receivers.filter((r) => r.seen && !inSession(r));
    root.querySelector('#rcv-scan').hidden = !(s.state === 'searching' && !P.receivers.length);
    const note = root.querySelector('#rcv-note'), empty = root.querySelector('#rcv-empty');
    const noLink = !P.receivers.length && P.adapters.length === 0;
    note.hidden = !(noLink || (!P.receivers.length && P.scanError));
    note.textContent = P.scanError || 'No Thunderbolt or USB4 network connection found. Connect the cable.';
    empty.hidden = !!free.length || !note.hidden || P.receivers.some(inSession);
    const filesOn = P.settings.files !== false;
    const list = root.querySelector('#rcv-list');
    list.replaceChildren(...free.map((r) => P.el('div', { class: 'rrow' },
      P.icon('display', 18),
      P.el('div', { class: 'grow' }, P.el('div', {}, r.name || 'Receiver'), P.el('div', { class: 'small muted' }, (r.w || '?') + '×' + (r.h || '?') + ' @ ' + (r.hz || '?') + ' Hz')),
      filesOn ? P.el('button', { class: 'small', disabled: r.busy, title: 'Exchange files without using the iMac as a display', onclick: () => P.cmd('connect', { id: r.id, args: [r.id, 'files'] }) }, 'Files only') : null,
      P.el('button', { class: 'small', disabled: r.busy, onclick: () => P.cmd('connect', { id: r.id }) }, r.busy ? 'Busy' : 'Connect'))));
  },
});
