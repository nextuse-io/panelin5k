// SPDX-License-Identifier: GPL-3.0-only
// Advanced (collapsed, like the macOS panel): the network interface in use. The other choices (start with Windows, sound,
// paired receivers) are in the Settings window. The engine has no development host option, so there is no host field.
P5K.section('advanced', {
  render(P, root) {
    root.querySelector('#adv-iface').textContent = P.adapters.length ? P.adapters.join(', ') : 'none found';
  },
});
