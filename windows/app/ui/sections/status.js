// SPDX-License-Identifier: GPL-3.0-only
// The header's dot and word (same words as the macOS panel) and a note when something outside the panel needs fixing.
P5K.section('status', {
  render(P, root) {
    const s = P.state;
    const [cls, word] = s.state === 'connected' ? (s.files_only ? ['files', 'Files only'] : ['connected', 'Connected'])
      : s.state === 'connecting' || s.state === 'pairing' ? ['connecting', 'Connecting']
      : s.state === 'error' ? ['error', 'Error'] : ['off', 'Not connected'];
    document.getElementById('head-dot').className = 'dot ' + cls;
    document.getElementById('head-word').textContent = word;
    // The engine's detail while nothing is running and no card shows it (e.g. the display driver is missing).
    const show = s.state === 'searching' && !!s.detail && P.receivers.length > 0;
    root.hidden = !show;
    root.querySelector('#status-note').textContent = show ? s.detail : '';
  },
});
