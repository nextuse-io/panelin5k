// SPDX-License-Identifier: GPL-3.0-only
// Footer (the macOS panel's PanelFooter and DonationNote): equal-width icon tiles Settings / Quit, then the donation note,
// which editions that do not ask for support leave out. Settings opens the Settings window.
P5K.section('footer', {
  init(P, root) {
    root.querySelector('#ft-settings-icon').append(P.icon('gear', 18));
    root.querySelector('#ft-quit-icon').append(P.icon('power', 18));
    root.querySelector('#ft-heart').append(P.icon('heart', 16));
    root.querySelector('#ft-quit').addEventListener('click', () => P.ui('quit'));
    root.querySelector('#ft-settings').addEventListener('click', () => P.ui('open', { what: 'settings' }));
    root.querySelector('#ft-update-link').addEventListener('click', (e) => { e.preventDefault(); P.ui('open', { what: 'update' }); });
    root.querySelector('#ft-support').addEventListener('click', (e) => { e.preventDefault(); P.ui('open', { what: 'support' }); });
  },
  render(P, root) {
    const u = P.app.update, note = root.querySelector('#ft-update');
    note.hidden = !(u && u.available);
    if (!note.hidden) { root.querySelector('#ft-update-text').textContent = 'Update available: ' + u.version; root.querySelector('#ft-update-link').hidden = !u.url; }
    root.querySelector('#ft-donate').hidden = P.app.asks_for_donation !== true;
    const slot = root.querySelector('#ft-action-slot'); slot.hidden = !slot.childNodes.length;
  },
});
