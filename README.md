# Ferrite Userland

Cohesive Wayland desktop environment, native apps, themes, icons, and Arch/AUR-style packages for [Ferrite OS](https://github.com/lxe/ferrite).

Built around a patched **`labwc`** + **`wlroots 0.20`** stack with quartic squircle (`u⁴ + v⁴ = 1`) window corners, continuous 1px corner rims, squircle-aware drop shadows, and the obsidian OKLCH **Ferrite-Dark** design system.

## Packages (`packages/`)

Every component ships as a standard Arch `PKGBUILD` so it can be built natively with `makepkg -si` inside Ferrite OS or packaged together via `make packages`:

| Package | Upstream / Source | What it provides |
|---|---|---|
| [`ferrite-wlroots`](packages/ferrite-wlroots/PKGBUILD) | `wlroots 0.20.2` + patch | `/usr/local/lib/libwlroots-0.20.so` with analytical GLES2 + cached Pixman quartic squircle corner clipping |
| [`ferrite-labwc`](packages/ferrite-labwc/PKGBUILD) | `labwc 0.20.3` + patch | `/usr/local/bin/labwc` with 4-corner squircle rims (SSD & border-only) and squircle-cutout drop shadows |
| [`ferrite-settings`](packages/ferrite-settings/PKGBUILD) | `apps/settings/` (Rust GTK3) | Unified Settings UI: Sound (`FerriteMix` + mic test), Dictation (Remote/Local Whisper), Keyboard, Mouse, Shortcuts, Display, Sensors, About |
| [`ferrite-yapyap`](packages/ferrite-yapyap/PKGBUILD) | `apps/yapyap/` (Rust) | Push-to-talk dictation daemon + Wayland virtual keyboard typer + local `whisperd` runtime manager |
| [`ferrite-desktop`](packages/ferrite-desktop/PKGBUILD) | `theme/`, `config/`, `apps/bar/`, `apps/shims/` | `Ferrite-Dark` GTK3 + `labwc` theme, `Ferrite-Icons` SVGs, `04-Counter` obsidian wallpaper, `ferrite-bar` taskbar/tray, `ferrite-bwrap` shim, `ferrite-shot`, `poweroff`/`reboot`, `desktop` session, `foot`/`fuzzel`/`zsh`/fontconfig defaults |

## Structure

```
apps/
  settings/         Rust GTK3 Ferrite Settings app
  yapyap/           Rust push-to-talk Whisper dictation daemon
  bar/              Native Wayland taskbar + system tray (ferrite-bar)
  shims/            ferrite-bwrap, ferrite-exact-scale, powerctl, ferrite-shot
packages/           Arch/AUR-style PKGBUILDs + compositor patch series
theme/              Ferrite-Dark GTK3/labwc theme, Ferrite-Icons, wallpaper, fontconfig
config/             labwc, foot, fuzzel, zsh, curated .desktop entries, branding
rootfs/             PID 1 init, labwc desktop launcher, base package list, mkrootfs.sh
```

## Quick Usage

```bash
# Build all native apps and helpers
make build

# Build all 5 Arch packages into dist/*.pkg.tar.zst
make packages

# Install into a user's home (~/.local and ~/.config, no root required)
make install-user

# Install into a mounted Ferrite rootfs
sudo make install-rootfs DESTDIR=/mnt/ferrite-p5

# Or build any single package AUR-style:
cd packages/ferrite-settings && makepkg -si
```

## License

MIT (see `LICENSE`). Upstream compositor patches inherit their respective upstream licenses (`wlroots`: MIT, `labwc`: GPL-2.0-only).
