# linux/distro/omarchy

`panelin5k-system.sh` sets up the system prerequisites of an iMac18,3 or iMac19,1 (`lib/models.sh` says what differs) in one go:

```sh
./panelin5k-system.sh status                 # read-only
./panelin5k-system.sh preflight              # read-only: 5K output, iGPU, VA-API, kernel series, Thunderbolt
./panelin5k-system.sh apply --dry-run all    # prints every command, changes nothing
./panelin5k-system.sh apply all              # boot -> 5k -> igpu (asks before each; sudo; --yes to skip prompts)
./panelin5k-system.sh remove igpu            # reverse order for `remove all`
```

Vendored from omarchy-imac18-3 (MIT, see `../../../THIRD_PARTY_NOTICES.md`) under `../../hardware/` (`imac-5k/5k`, `imac18-3/igpu`) and here (`boot/`, `lib/`), with fixes:

- **Kernel options are a managed block** (`lib/limine-cmdline.sh`) appended with `+=`. Upstream's `sed` only matched `KERNEL_CMDLINE[default]="..."` and silently changed nothing on Omarchy's `+=` file, then rebuilt the UKI without the i915 options (a visible iGPU without them can mute audio or blank the panel). Detection sources the file instead of grepping it.
- **Every boot change is verified** against the embedded `.cmdline` of the UKI; on a mismatch the installer stops and says not to reboot.
- **UKI path by glob** (`omarchy_linux-omarchy.efi`); upstream's hook and 5K script hard-coded `omarchy_linux.efi`.
- `5k` skips the 20-40 min amdgpu build when the module is already patched for the target kernel.

`lib/amdgpu-5k.sh` is the Omarchy adapter for the 5K module build: which kernel source (kernel.org + linux-omarchy's patches from omarchy-pkgs) and the boot steps (Limine cmdline, `limine-mkinitcpio`, shadowing configs, UKI fallback). `../../hardware/imac-5k/5k/patch-imac5k-amdgpu.sh` sources it; another distro provides its own (`PANELIN5K_DISTRO_5K_LIB`). What the script does on Omarchy is pinned by `../../tools/test-5k-omarchy-trace.sh` (Linux, needs bwrap).

Tests for the cmdline helper: `bash lib/test-limine-cmdline.sh`. The boot-affecting paths have only been dry-run on the iMac; the first real run is `apply igpu`.

## `panelin5k-setup`

The one-command installer around these parts (stages, `update`, `verify`, `remove`): `docs/install/receiver-omarchy.md`. Test: `bash ../../tools/test-omarchy-setup.sh` (sandbox with fake `sudo`, `snapper`, `systemctl`, `cargo`; no root).

## Desktop integration

`desktop-integration.sh install|uninstall|status` adds the receiver's control panels to the user's desktop as clearly marked blocks (`>>> panelin5k` … `<<< panelin5k`) and files, from `desktop/` (Omarchy) and `../../receiver/dist/` (distro-neutral); `uninstall` removes exactly those (first-install backups stay as `*.panelin5k-backup`). No sudo. An install that changes the window rule keeps the old `panelin5k.lua` in `~/.local/share/panelin5k/backup/` and runs `hyprctl reload`. Each part is skipped when its target is not there:

| Part | Target |
|---|---|
| app | `~/.local/share/applications/org.panelin5k.Control.desktop`, icon `~/.local/share/icons/hicolor/scalable/apps/panelin5k.svg` |
| systemd | `~/.config/systemd/user/panelin5k-receiver.service` (`--enable` starts it) |
| hypr | `~/.config/hypr/panelin5k.lua` (fullscreen from the first frame, workspace `9 silent`, or `--workspace N` / `special` (hidden until shown), key `SUPER + ALT + M`) + a `require_optional` block at the end of `hyprland.lua` |
| menu | an "Panelin5K" block in `~/.config/omarchy/extensions/omarchy-menu.jsonc` |
| plugin | the Omarchy shell bar widget `panelin5k.control` in `~/.config/omarchy/plugins/`, then `omarchy plugin enable panelin5k.control --section right` |
| waybar | a `custom/panelin5k` block + `modules-right` entry in `~/.config/waybar/config(.jsonc)` and a CSS block in `style.css` |

Test it against a copy: `--config-home /tmp/x/config --data-home /tmp/x/data` (no systemctl / hyprctl / omarchy-shell calls then). `--bindir` (default `~/.local/bin`) is where the binaries are expected.
