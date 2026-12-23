// SPDX-License-Identifier: GPL-3.0-only
// File exchange (the macOS panel's FilesSection): the switch, the drop folder buttons and a note when a file could not be sent.
// Running transfers are drawn by the session card. Engine events used: `settings` (files, files_folder), `files`.
P5K.section('files', {
  init(P, root) {
    root.querySelector('#fl-change').addEventListener('click', () => P.ui('pick_folder'));
    root.querySelector('#fl-open').addEventListener('click', () => P.ui('open_folder'));
    root.querySelector('#fl-default').addEventListener('click', () => P.cmd('files', { args: ['folder', 'default'] }));
  },
  onEvent(ev, P, root) {
    if (ev.event === 'state' && ev.state !== 'connected') root._fail = null;
    if (ev.event !== 'files') return;
    if (ev.kind === 'session' && ev.active && ev.listening === false) root._fail = 'This PC cannot receive files right now: the files port is in use. Sending still works.';
    else if (ev.kind === 'failed') root._fail = 'Could not send ' + ev.name + ': ' + ev.message;
    else if (ev.kind === 'received') root._fail = null;
    else if (ev.kind === 'notice') P.toast(ev.message); // a file arrived and no Windows notification could be shown
  },
  render(P, root) {
    const st = P.settings, on = st.files !== false;
    const slot = root.querySelector('#fl-on-slot');
    if (slot._v !== on) { slot._v = on; slot.replaceChildren(P.checkbox('fl-on', 'File exchange', on, (v) => P.cmd('files', { on: v }))); }
    root.querySelector('#fl-more').hidden = !on;
    root.querySelector('#fl-default').hidden = !st.files_folder;
    root.querySelector('#fl-open').disabled = !st.files_root;
    const fail = root.querySelector('#fl-fail');
    fail.hidden = !root._fail; fail.textContent = root._fail || '';
  },
});
