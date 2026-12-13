# Ferrite OS Userland — unified build, Arch/AUR packaging, and installer
#
# Common targets:
#   make build                              Build all native Ferrite apps & C helpers
#   make packages                           Build all 5 Arch .pkg.tar.zst packages into dist/
#   make packages-local                     Build local packages only (settings, yapyap, desktop)
#   make install-user [TARGET_HOME=...]     Install user-local desktop into ~/.local & ~/.config
#   make install-rootfs DESTDIR=/mnt/p5     Install full cohesive desktop + rootfs into DESTDIR
#   make clean                              Remove build/ and dist/ artifacts

SHELL := /usr/bin/env bash
ROOT := $(abspath $(dir $(lastword $(MAKEFILE_LIST))))
BUILD := $(ROOT)/build
DIST := $(ROOT)/dist
TARGET_HOME ?= $(HOME)
DESTDIR ?=
WP_DIR := /usr/share/wayland-protocols

.PHONY: all build build-files build-settings build-yapyap build-session build-netfs build-printd build-bar build-shot build-shims \
        packages packages-local pkg-wlroots pkg-labwc pkg-thunar pkg-settings pkg-yapyap pkg-desktop \
        test-theme install-user install-rootfs clean

all: build

build: build-files build-settings build-yapyap build-session build-netfs build-printd build-bar build-shot build-shims

build-files:
	cd "$(ROOT)/apps" && cargo build --release --locked -p ferrite-files

build-settings:
	cd "$(ROOT)/apps" && cargo build --release --locked -p ferrite-settings

build-yapyap:
	cd "$(ROOT)/apps/yapyap" && cargo build --release --locked

build-session:
	cd "$(ROOT)/apps/session" && cargo build --release --locked

build-netfs:
	cd "$(ROOT)/apps/netfs" && cargo build --release --locked

build-printd:
	cd "$(ROOT)/apps/printd" && cargo build --release

build-bar:
	@mkdir -p "$(BUILD)/bar"
	wayland-scanner client-header "$(WP_DIR)/staging/fractional-scale/fractional-scale-v1.xml" "$(BUILD)/bar/fractional-scale-v1-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/staging/fractional-scale/fractional-scale-v1.xml" "$(BUILD)/bar/fractional-scale-v1-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/stable/viewporter/viewporter.xml" "$(BUILD)/bar/viewporter-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/stable/viewporter/viewporter.xml" "$(BUILD)/bar/viewporter-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/stable/xdg-shell/xdg-shell.xml" "$(BUILD)/bar/xdg-shell-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/stable/xdg-shell/xdg-shell.xml" "$(BUILD)/bar/xdg-shell-protocol.c"
	wayland-scanner client-header "$(ROOT)/apps/bar/protocols/wlr-layer-shell-unstable-v1.xml" "$(BUILD)/bar/wlr-layer-shell-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(ROOT)/apps/bar/protocols/wlr-layer-shell-unstable-v1.xml" "$(BUILD)/bar/wlr-layer-shell-unstable-v1-protocol.c"
	wayland-scanner client-header "$(ROOT)/apps/bar/protocols/wlr-foreign-toplevel-management-unstable-v1.xml" "$(BUILD)/bar/wlr-foreign-toplevel-management-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(ROOT)/apps/bar/protocols/wlr-foreign-toplevel-management-unstable-v1.xml" "$(BUILD)/bar/wlr-foreign-toplevel-management-unstable-v1-protocol.c"
	gcc -O2 -Wall -Wextra -I"$(BUILD)/bar" -I"$(ROOT)/apps/bar" \
		"$(ROOT)/apps/bar/ferrite-bar.c" \
		"$(ROOT)/apps/bar/sni_tray.c" \
		"$(BUILD)/bar/fractional-scale-v1-protocol.c" \
		"$(BUILD)/bar/viewporter-protocol.c" \
		"$(BUILD)/bar/xdg-shell-protocol.c" \
		"$(BUILD)/bar/wlr-layer-shell-unstable-v1-protocol.c" \
		"$(BUILD)/bar/wlr-foreign-toplevel-management-unstable-v1-protocol.c" \
		$$(pkg-config --cflags --libs wayland-client pangocairo cairo libsystemd librsvg-2.0) -lm \
		-o "$(BUILD)/ferrite-bar-bin"

build-shot:
	@mkdir -p "$(BUILD)/shot"
	wayland-scanner client-header "$(WP_DIR)/stable/viewporter/viewporter.xml" "$(BUILD)/shot/viewporter-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/stable/viewporter/viewporter.xml" "$(BUILD)/shot/viewporter-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/stable/xdg-shell/xdg-shell.xml" "$(BUILD)/shot/xdg-shell-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/stable/xdg-shell/xdg-shell.xml" "$(BUILD)/shot/xdg-shell-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/unstable/tablet/tablet-unstable-v2.xml" "$(BUILD)/shot/tablet-unstable-v2-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/unstable/tablet/tablet-unstable-v2.xml" "$(BUILD)/shot/tablet-unstable-v2-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/unstable/xdg-output/xdg-output-unstable-v1.xml" "$(BUILD)/shot/xdg-output-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/unstable/xdg-output/xdg-output-unstable-v1.xml" "$(BUILD)/shot/xdg-output-unstable-v1-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/staging/cursor-shape/cursor-shape-v1.xml" "$(BUILD)/shot/cursor-shape-v1-client-protocol.h"
	wayland-scanner private-code  "$(WP_DIR)/staging/cursor-shape/cursor-shape-v1.xml" "$(BUILD)/shot/cursor-shape-v1-protocol.c"
	wayland-scanner client-header "$(ROOT)/apps/bar/protocols/wlr-layer-shell-unstable-v1.xml" "$(BUILD)/shot/wlr-layer-shell-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(ROOT)/apps/bar/protocols/wlr-layer-shell-unstable-v1.xml" "$(BUILD)/shot/wlr-layer-shell-unstable-v1-protocol.c"
	wayland-scanner client-header "$(WP_DIR)/staging/ext-data-control/ext-data-control-v1.xml" "$(BUILD)/shot/ext-data-control-v1-client-protocol.h"
	wayland-scanner private-code "$(WP_DIR)/staging/ext-data-control/ext-data-control-v1.xml" "$(BUILD)/shot/ext-data-control-v1-protocol.c"
	wayland-scanner client-header "$(ROOT)/apps/shot/protocols/wlr-screencopy-unstable-v1.xml" "$(BUILD)/shot/wlr-screencopy-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(ROOT)/apps/shot/protocols/wlr-screencopy-unstable-v1.xml" "$(BUILD)/shot/wlr-screencopy-unstable-v1-protocol.c"
	gcc -O2 -Wall -Wextra -I"$(BUILD)/shot" \
		"$(ROOT)/apps/shot/clipboard.c" \
		"$(ROOT)/apps/shot/ferrite-shot.c" \
		"$(BUILD)/shot/viewporter-protocol.c" \
		"$(BUILD)/shot/xdg-shell-protocol.c" \
		"$(BUILD)/shot/tablet-unstable-v2-protocol.c" \
		"$(BUILD)/shot/xdg-output-unstable-v1-protocol.c" \
		"$(BUILD)/shot/cursor-shape-v1-protocol.c" \
		"$(BUILD)/shot/wlr-layer-shell-unstable-v1-protocol.c" \
		"$(BUILD)/shot/ext-data-control-v1-protocol.c" \
		"$(BUILD)/shot/wlr-screencopy-unstable-v1-protocol.c" \
		$$(pkg-config --cflags --libs wayland-client wayland-cursor pangocairo cairo libpng glib-2.0) -lm \
		-o "$(BUILD)/ferrite-shot"

build-shims:
	@mkdir -p "$(BUILD)/shims"
	wayland-scanner client-header "$(ROOT)/apps/bar/protocols/wlr-foreign-toplevel-management-unstable-v1.xml" "$(BUILD)/shims/wlr-foreign-toplevel-management-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(ROOT)/apps/bar/protocols/wlr-foreign-toplevel-management-unstable-v1.xml" "$(BUILD)/shims/wlr-foreign-toplevel-management-unstable-v1-protocol.c"
	wayland-scanner client-header "$(ROOT)/apps/yapyap/protocols/virtual-keyboard-unstable-v1.xml" "$(BUILD)/shims/virtual-keyboard-unstable-v1-client-protocol.h"
	wayland-scanner private-code  "$(ROOT)/apps/yapyap/protocols/virtual-keyboard-unstable-v1.xml" "$(BUILD)/shims/virtual-keyboard-unstable-v1-protocol.c"
	gcc -O2 -Wall -Wextra "$(ROOT)/apps/shims/ferrite-bwrap.c" -o "$(BUILD)/bwrap"
	gcc -O2 -Wall -Wextra -shared -fPIC "$(ROOT)/apps/shims/ferrite-exact-scale.c" -ldl -lm -o "$(BUILD)/libferrite-exact-scale.so"
	gcc -O2 -Wall -Wextra "$(ROOT)/apps/shims/powerctl.c" -o "$(BUILD)/poweroff"
	gcc -O2 -Wall -Wextra -I"$(BUILD)/shims" \
		"$(ROOT)/apps/shims/ferrite-winctl.c" \
		"$(BUILD)/shims/wlr-foreign-toplevel-management-unstable-v1-protocol.c" \
		"$(BUILD)/shims/virtual-keyboard-unstable-v1-protocol.c" \
		$$(pkg-config --cflags --libs wayland-client xkbcommon) \
		-o "$(BUILD)/ferrite-winctl"

# --- Arch / AUR-style PKGBUILD targets (outputs .pkg.tar.zst into dist/) ---

packages: pkg-wlroots pkg-labwc pkg-thunar packages-local

packages-local: pkg-settings pkg-yapyap pkg-desktop

pkg-wlroots:
	@mkdir -p "$(DIST)" "$(BUILD)/pkg/ferrite-wlroots"
	cd "$(ROOT)/packages/ferrite-wlroots" && \
		PKGDEST="$(DIST)" BUILDDIR="$(BUILD)/pkg/ferrite-wlroots" \
		makepkg -fc --nodeps --skipinteg

pkg-labwc: pkg-wlroots
	@mkdir -p "$(DIST)" "$(BUILD)/pkg/ferrite-labwc" "$(BUILD)/wlr-stage"
	@rm -rf "$(BUILD)/wlr-stage" && mkdir -p "$(BUILD)/wlr-stage"
	@tar -xf $$(ls -t "$(DIST)"/ferrite-wlroots-[0-9]*.pkg.tar.* | head -n 1) -C "$(BUILD)/wlr-stage"
	@sed -i "s|^prefix=/usr/local|prefix=$(BUILD)/wlr-stage/usr/local|" \
		"$(BUILD)/wlr-stage/usr/local/lib/pkgconfig/wlroots-0.20.pc"
	cd "$(ROOT)/packages/ferrite-labwc" && \
		FERRITE_WLR_STAGE="$(BUILD)/wlr-stage" \
		PKGDEST="$(DIST)" BUILDDIR="$(BUILD)/pkg/ferrite-labwc" \
		makepkg -fc --nodeps --skipinteg

pkg-thunar:
	@mkdir -p "$(DIST)" "$(BUILD)/pkg/ferrite-thunar"
	cd "$(ROOT)/packages/ferrite-thunar" && \
		PKGDEST="$(DIST)" BUILDDIR="$(BUILD)/pkg/ferrite-thunar" \
		makepkg -fc --nodeps --skipinteg

pkg-settings:
	@mkdir -p "$(DIST)" "$(BUILD)/pkg/ferrite-settings"
	cd "$(ROOT)/packages/ferrite-settings" && \
		FERRITE_USERLAND_ROOT="$(ROOT)" \
		PKGDEST="$(DIST)" BUILDDIR="$(BUILD)/pkg/ferrite-settings" \
		makepkg -fc --nodeps

pkg-yapyap:
	@mkdir -p "$(DIST)" "$(BUILD)/pkg/ferrite-yapyap"
	cd "$(ROOT)/packages/ferrite-yapyap" && \
		FERRITE_USERLAND_ROOT="$(ROOT)" \
		PKGDEST="$(DIST)" BUILDDIR="$(BUILD)/pkg/ferrite-yapyap" \
		makepkg -fc --nodeps

pkg-desktop:
	@mkdir -p "$(DIST)" "$(BUILD)/pkg/ferrite-desktop"
	cd "$(ROOT)/packages/ferrite-desktop" && \
		FERRITE_USERLAND_ROOT="$(ROOT)" \
		PKGDEST="$(DIST)" BUILDDIR="$(BUILD)/pkg/ferrite-desktop" \
		makepkg -fc --nodeps

# --- Cohesive user-local installer (~/.local & ~/.config, no root needed) ---

install-user: build
	@set -euo pipefail; \
	H="$(TARGET_HOME)"; \
	install -d "$$H/.local/bin" \
		"$$H/.local/share/applications" \
		"$$H/.local/share/themes/Ferrite-Dark/gtk-3.0" \
		"$$H/.local/share/themes/Ferrite-Dark/gtk-4.0" \
		"$$H/.local/share/themes/Ferrite-Dark/openbox-3" \
		"$$H/.local/share/icons" \
		"$$H/.local/share/ferrite" \
		"$$H/.config/gtk-3.0" \
		"$$H/.config/gtk-4.0" \
		"$$H/.config/fontconfig/conf.d" \
		"$$H/.config/labwc" \
		"$$H/.config/foot" \
		"$$H/.config/ferrite/services.d" \
		"$$H/.config/pipewire/pipewire.conf.d" \
		"$$H/.config/pipewire/client.conf.d" \
		"$$H/.config/wireplumber/wireplumber.conf.d" \
		"$$H/.config/xdg-desktop-portal"; \
	FILES_BIN="$(ROOT)/apps/target/x86_64-unknown-linux-gnu/release/ferrite-files"; \
	[[ -x "$$FILES_BIN" ]] || FILES_BIN="$(ROOT)/apps/target/release/ferrite-files"; \
	SETTINGS_BIN="$(ROOT)/apps/target/x86_64-unknown-linux-gnu/release/ferrite-settings"; \
	[[ -x "$$SETTINGS_BIN" ]] || SETTINGS_BIN="$(ROOT)/apps/target/release/ferrite-settings"; \
	YAPYAP_BIN="$(ROOT)/apps/yapyap/target/x86_64-unknown-linux-gnu/release/ferrite-yapyap"; \
	[[ -x "$$YAPYAP_BIN" ]] || YAPYAP_BIN="$(ROOT)/apps/yapyap/target/release/ferrite-yapyap"; \
	SESSION_BIN="$(ROOT)/apps/session/target/x86_64-unknown-linux-gnu/release/ferrite-session"; \
	[[ -x "$$SESSION_BIN" ]] || SESSION_BIN="$(ROOT)/apps/session/target/release/ferrite-session"; \
	PRINTD_BIN="$(ROOT)/apps/printd/target/x86_64-unknown-linux-gnu/release/ferrite-printd"; \
	[[ -x "$$PRINTD_BIN" ]] || PRINTD_BIN="$(ROOT)/apps/printd/target/release/ferrite-printd"; \
	install -m 755 "$$FILES_BIN" "$$H/.local/bin/ferrite-files"; \
	install -m 755 "$$SETTINGS_BIN" "$$H/.local/bin/ferrite-settings"; \
	install -m 755 "$$YAPYAP_BIN" "$$H/.local/bin/ferrite-yapyap"; \
	install -m 755 "$$SESSION_BIN" "$$H/.local/bin/ferrite-session"; \
	install -m 755 "$$PRINTD_BIN" "$$H/.local/bin/ferrite-printd"; \
	ln -sf ferrite-session "$$H/.local/bin/ferrite-svc"; \
	install -m 755 "$(BUILD)/ferrite-bar-bin" "$$H/.local/bin/ferrite-bar-bin"; \
	install -m 755 "$(BUILD)/ferrite-winctl" "$$H/.local/bin/ferrite-winctl"; \
	install -m 755 "$(BUILD)/bwrap" "$$H/.local/bin/bwrap"; \
	install -m 755 "$(BUILD)/ferrite-shot" "$$H/.local/bin/ferrite-shot"; \
	install -m 644 "$(ROOT)/theme/index.theme" "$$H/.local/share/themes/Ferrite-Dark/index.theme"; \
	install -m 644 "$(ROOT)/theme/gtk-3.0/gtk.css" "$$H/.local/share/themes/Ferrite-Dark/gtk-3.0/gtk.css"; \
	install -m 644 "$(ROOT)/theme/gtk-4.0/gtk.css" "$$H/.local/share/themes/Ferrite-Dark/gtk-4.0/gtk.css"; \
	install -m 644 "$(ROOT)/theme/labwc/themerc" "$$H/.local/share/themes/Ferrite-Dark/openbox-3/themerc"; \
	install -m 644 "$(ROOT)/theme/gtk-3.0/settings.ini" "$$H/.config/gtk-3.0/settings.ini"; \
	install -m 644 "$(ROOT)/theme/gtk-4.0/gtk.css" "$$H/.config/gtk-4.0/gtk.css"; \
	install -m 644 "$(ROOT)/theme/gtk-4.0/settings.ini" "$$H/.config/gtk-4.0/settings.ini"; \
	install -m 644 "$(ROOT)/theme/fonts-fallback.conf" "$$H/.config/fontconfig/conf.d/59-ferrite-fallback.conf"; \
	rm -rf "$$H/.local/share/icons/Ferrite-Icons" "$$H/.local/share/icons/Ferrite-Icons-Mono"; \
	cp -a "$(ROOT)/theme/icons/Ferrite-Icons" "$$H/.local/share/icons/Ferrite-Icons"; \
	cp -a "$(ROOT)/theme/icons/Ferrite-Icons-Mono" "$$H/.local/share/icons/Ferrite-Icons-Mono"; \
	install -m 644 "$(ROOT)/theme/wallpaper.png" "$$H/.local/share/ferrite/wallpaper.png"; \
	install -d "$$H/Pictures/Wallpapers"; \
	install -m 644 "$(ROOT)/theme/wallpapers/"* "$$H/Pictures/Wallpapers/"; \
	install -m 644 "$(ROOT)/config/applications/"*.desktop "$$H/.local/share/applications/"; \
	install -m 644 "$(ROOT)/config/labwc/rc.xml" "$$H/.config/labwc/rc.xml"; \
	install -m 644 "$(ROOT)/config/labwc/menu.xml" "$$H/.config/labwc/menu.xml"; \
	install -m 755 "$(ROOT)/config/labwc/autostart" "$$H/.config/labwc/autostart"; \
	install -m 755 "$(ROOT)/apps/bar/ferrite-bar" "$$H/.config/labwc/ferrite-bar"; \
	install -m 644 "$(ROOT)/config/foot.ini" "$$H/.config/foot/foot.ini"; \
	install -m 644 "$(ROOT)/config/services.d/"*.conf "$$H/.config/ferrite/services.d/"; \
	install -m 644 "$(ROOT)/config/pipewire/pipewire.conf.d/10-ferrite.conf" "$$H/.config/pipewire/pipewire.conf.d/10-ferrite.conf"; \
	install -m 644 "$(ROOT)/config/pipewire/client.conf.d/10-ferrite.conf" "$$H/.config/pipewire/client.conf.d/10-ferrite.conf"; \
	install -m 644 "$(ROOT)/config/wireplumber/wireplumber.conf.d/10-ferrite.conf" "$$H/.config/wireplumber/wireplumber.conf.d/10-ferrite.conf"; \
	install -m 644 "$(ROOT)/config/xdg-desktop-portal/portals.conf" "$$H/.config/xdg-desktop-portal/portals.conf"; \
	echo "Installed Ferrite userland cleanly into $$H/.local and $$H/.config"

# --- Full rootfs installer (installs into mounted Ferrite rootfs DESTDIR) ---

install-rootfs: build
	@test -n "$(DESTDIR)" || { echo "Usage: make install-rootfs DESTDIR=/mnt/ferrite-p5" >&2; exit 2; }
	@set -euo pipefail; \
	D="$(DESTDIR)"; \
	FILES_BIN="$(ROOT)/apps/target/x86_64-unknown-linux-gnu/release/ferrite-files"; \
	[[ -x "$$FILES_BIN" ]] || FILES_BIN="$(ROOT)/apps/target/release/ferrite-files"; \
	SETTINGS_BIN="$(ROOT)/apps/target/x86_64-unknown-linux-gnu/release/ferrite-settings"; \
	[[ -x "$$SETTINGS_BIN" ]] || SETTINGS_BIN="$(ROOT)/apps/target/release/ferrite-settings"; \
	YAPYAP_BIN="$(ROOT)/apps/yapyap/target/x86_64-unknown-linux-gnu/release/ferrite-yapyap"; \
	[[ -x "$$YAPYAP_BIN" ]] || YAPYAP_BIN="$(ROOT)/apps/yapyap/target/release/ferrite-yapyap"; \
	SESSION_BIN="$(ROOT)/apps/session/target/x86_64-unknown-linux-gnu/release/ferrite-session"; \
	[[ -x "$$SESSION_BIN" ]] || SESSION_BIN="$(ROOT)/apps/session/target/release/ferrite-session"; \
	PRINTD_BIN="$(ROOT)/apps/printd/target/x86_64-unknown-linux-gnu/release/ferrite-printd"; \
	[[ -x "$$PRINTD_BIN" ]] || PRINTD_BIN="$(ROOT)/apps/printd/target/release/ferrite-printd"; \
	install -Dm755 "$(ROOT)/rootfs/init" "$$D/init"; \
	install -Dm755 "$(ROOT)/rootfs/desktop" "$$D/usr/local/bin/desktop"; \
	install -Dm755 "$(ROOT)/rootfs/ferrite-tailscaled" "$$D/usr/local/bin/ferrite-tailscaled"; \
	install -Dm755 "$(ROOT)/rootfs/ferrite-tailscale-systray" "$$D/usr/local/bin/ferrite-tailscale-systray"; \
	install -Dm755 "$(ROOT)/rootfs/ferrite-localsend" "$$D/usr/local/bin/ferrite-localsend"; \
	install -Dm755 "$$FILES_BIN" "$$D/usr/local/bin/ferrite-files"; \
	install -Dm755 "$$SETTINGS_BIN" "$$D/usr/local/bin/ferrite-settings"; \
	install -Dm755 "$$YAPYAP_BIN" "$$D/usr/local/bin/ferrite-yapyap"; \
	install -Dm755 "$$SESSION_BIN" "$$D/usr/local/bin/ferrite-session"; \
	install -Dm755 "$$PRINTD_BIN" "$$D/usr/local/bin/ferrite-printd"; \
	ln -sf ferrite-session "$$D/usr/local/bin/ferrite-svc"; \
	install -Dm755 "$(BUILD)/ferrite-bar-bin" "$$D/usr/local/bin/ferrite-bar-bin"; \
	install -Dm755 "$(BUILD)/ferrite-winctl" "$$D/usr/local/bin/ferrite-winctl"; \
	install -Dm755 "$(BUILD)/bwrap" "$$D/usr/local/bin/bwrap"; \
	install -Dm755 "$(BUILD)/libferrite-exact-scale.so" "$$D/usr/local/lib/libferrite-exact-scale.so"; \
	install -Dm755 "$(BUILD)/poweroff" "$$D/usr/local/bin/poweroff"; \
	ln -sf poweroff "$$D/usr/local/bin/reboot"; \
	install -Dm755 "$(BUILD)/ferrite-shot" "$$D/usr/local/bin/ferrite-shot"; \
	install -Dm644 "$(ROOT)/config/labwc/rc.xml" "$$D/etc/xdg/labwc/rc.xml"; \
	install -Dm644 "$(ROOT)/config/labwc/menu.xml" "$$D/etc/xdg/labwc/menu.xml"; \
	install -Dm755 "$(ROOT)/config/labwc/autostart" "$$D/etc/xdg/labwc/autostart"; \
	install -Dm755 "$(ROOT)/apps/bar/ferrite-bar" "$$D/etc/xdg/labwc/ferrite-bar"; \
	install -Dm644 "$(ROOT)/config/foot.ini" "$$D/etc/xdg/foot/foot.ini"; \
	install -d "$$D/etc/ferrite/services.d"; \
	install -m 644 "$(ROOT)/config/services.d/"*.conf "$$D/etc/ferrite/services.d/"; \
	install -Dm644 "$(ROOT)/config/pipewire/pipewire.conf.d/10-ferrite.conf" "$$D/etc/pipewire/pipewire.conf.d/10-ferrite.conf"; \
	install -Dm644 "$(ROOT)/config/pipewire/client.conf.d/10-ferrite.conf" "$$D/etc/pipewire/client.conf.d/10-ferrite.conf"; \
	install -Dm644 "$(ROOT)/config/wireplumber/wireplumber.conf.d/10-ferrite.conf" "$$D/etc/wireplumber/wireplumber.conf.d/10-ferrite.conf"; \
	install -Dm644 "$(ROOT)/config/xdg-desktop-portal/portals.conf" "$$D/etc/xdg/xdg-desktop-portal/portals.conf"; \
	install -Dm644 "$(ROOT)/theme/fonts-local.conf" "$$D/etc/fonts/local.conf"; \
	install -Dm644 "$(ROOT)/theme/fonts-fallback.conf" "$$D/etc/fonts/conf.d/59-ferrite-fallback.conf"; \
	install -Dm644 "$(ROOT)/config/zshrc" "$$D/root/.zshrc"; \
	install -Dm644 "$(ROOT)/theme/index.theme" "$$D/usr/share/themes/Ferrite-Dark/index.theme"; \
	install -Dm644 "$(ROOT)/theme/gtk-3.0/gtk.css" "$$D/usr/share/themes/Ferrite-Dark/gtk-3.0/gtk.css"; \
	install -Dm644 "$(ROOT)/theme/gtk-4.0/gtk.css" "$$D/usr/share/themes/Ferrite-Dark/gtk-4.0/gtk.css"; \
	install -Dm644 "$(ROOT)/theme/labwc/themerc" "$$D/usr/share/themes/Ferrite-Dark/openbox-3/themerc"; \
	install -Dm644 "$(ROOT)/theme/gtk-3.0/settings.ini" "$$D/etc/gtk-3.0/settings.ini"; \
	install -Dm644 "$(ROOT)/theme/gtk-4.0/gtk.css" "$$D/etc/gtk-4.0/gtk.css"; \
	install -Dm644 "$(ROOT)/theme/gtk-4.0/settings.ini" "$$D/etc/gtk-4.0/settings.ini"; \
	install -Dm644 "$(ROOT)/theme/99-ferrite-desktop.gschema.override" "$$D/usr/share/glib-2.0/schemas/99-ferrite-desktop.gschema.override"; \
	install -d "$$D/usr/share/icons"; \
	rm -rf "$$D/usr/share/icons/Ferrite-Icons" "$$D/usr/share/icons/Ferrite-Icons-Mono"; \
	cp -a "$(ROOT)/theme/icons/Ferrite-Icons" "$$D/usr/share/icons/Ferrite-Icons"; \
	cp -a "$(ROOT)/theme/icons/Ferrite-Icons-Mono" "$$D/usr/share/icons/Ferrite-Icons-Mono"; \
	install -Dm644 "$(ROOT)/theme/wallpaper.png" "$$D/usr/share/ferrite/wallpaper.png"; \
	install -d "$$D/usr/share/ferrite/wallpapers"; \
	install -m644 "$(ROOT)/theme/wallpapers/"* "$$D/usr/share/ferrite/wallpapers/"; \
	install -d "$$D/usr/share/applications"; \
	install -m644 "$(ROOT)/config/applications/"*.desktop "$$D/usr/share/applications/"; \
	install -Dm644 "$(ROOT)/config/branding/os-release" "$$D/usr/lib/os-release"; \
	install -Dm644 "$(ROOT)/config/branding/logo.txt" "$$D/usr/share/ferrite/logo.txt"; \
	install -Dm644 "$(ROOT)/config/branding/fastfetch.jsonc" "$$D/etc/xdg/fastfetch/config.jsonc"; \
	install -Dm644 "$(ROOT)/config/branding/motd" "$$D/etc/motd"; \
	echo "Installed Ferrite userland rootfs cleanly into $$D"

test-theme:
	@mkdir -p "$(BUILD)"
	gcc -O2 -Wall -Wextra "$(ROOT)/theme/gtk-3.0/test-theme.c" \
		$$(pkg-config --cflags --libs gtk+-3.0) -lm \
		-o "$(BUILD)/test-gtk-theme"
	"$(BUILD)/test-gtk-theme" --css "$(ROOT)/theme/gtk-3.0/gtk.css" $(if $(OUT),--out "$(OUT)",)

clean:
	rm -rf "$(BUILD)" "$(DIST)"
	rm -rf "$(ROOT)/apps/target" "$(ROOT)/apps/settings/target" "$(ROOT)/apps/yapyap/target" "$(ROOT)/apps/session/target"
