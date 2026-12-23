# Updates: what happens to 5K when Omarchy updates

The 5K picture comes from a patched `amdgpu` module that is built for **one exact kernel**. A new kernel brings the stock module, which has no 5K. Panelin5K handles this for you (when the `hooks` stage is installed):

1. After `pacman` installs a new `linux-omarchy`, a hook checks it:
   - **Supported series (iMac18,3: 7.1 to 7.3; iMac19,1: 7.3):** the patched module is rebuilt **in the background** (`panelin5k-rebuild@<version>.service`, 20 to 40 min the first time). You get a notification. **Do not reboot until the "5K is ready" notification arrives.** `panelin5k-ctl status` and the control app also show a warning while it runs.
   - **Unsupported series:** nothing is built. You get a loud warning, and `panelin5k-ctl status` shows it. **Keep booting the previous kernel** from the Limine menu (or a snapshot) until an Panelin5K update supports the new series.
2. If you rebooted too early, or a rebuild failed: the login check notifies "5K is missing". Run `panelin5k-setup repair`.
3. The audio driver is rebuilt by DKMS by itself.

## Rolling back
Omarchy keeps the previous kernel, and its patched module stays installed. Pick it from the Limine menu, or restore a Limine snapshot.

## Other things an update can change
Omarchy may refresh Hyprland or menu config (the window rule or menu entry can disappear): run `panelin5k-setup install integration` again (it reloads Hyprland). To update Panelin5K itself, on any kernel: `panelin5k-setup update`. If `ufw` is reset: `panelin5k-setup install firewall`. `panelin5k-setup verify` shows all of this.

The kernel series list and how to check a new one: `docs/KERNEL-SUPPORT.md`.
