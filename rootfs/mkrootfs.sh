#!/usr/bin/env bash
# Build a bootable Arch-based Ferrite OS disk image (ext4) with the cohesive
# Ferrite labwc desktop stack installed via Pacman packages.
#
# Usage:
#   ./rootfs/mkrootfs.sh [OUT.img] [SIZE_MB]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/build/rootfs.img}"
SIZE_MB="${2:-4096}"
MNT="$ROOT/build/rootfs-mnt"

mkdir -p "$(dirname "$OUT")" "$MNT"

cleanup() {
  sync
  sudo umount -R "$MNT" 2>/dev/null || true
}
trap cleanup EXIT

if [[ ! -f "$OUT" ]]; then
  truncate -s "${SIZE_MB}M" "$OUT"
  mkfs.ext4 -F -L ferrite-root "$OUT"
fi

sudo mount "$OUT" "$MNT"

PKGS="$(grep -vE '^\s*(#|$)' "$ROOT/rootfs/packages.txt" | tr '\n' ' ')"
echo "==> Bootstrapping Arch base into $MNT"
sudo pacstrap -K "$MNT" $PKGS

echo "==> Building Ferrite userland packages"
make -C "$ROOT" packages

echo "==> Installing Ferrite packages into $MNT"
sudo pacman --root "$MNT" --noconfirm -U \
  "$ROOT"/dist/ferrite-wlroots-[0-9]*.pkg.tar.* \
  "$ROOT"/dist/ferrite-labwc-[0-9]*.pkg.tar.* \
  "$ROOT"/dist/ferrite-settings-[0-9]*.pkg.tar.* \
  "$ROOT"/dist/ferrite-yapyap-[0-9]*.pkg.tar.* \
  "$ROOT"/dist/ferrite-desktop-[0-9]*.pkg.tar.*

echo "==> Installing /init and refreshing ldconfig"
sudo install -Dm755 "$ROOT/rootfs/init" "$MNT/init"
sudo install -Dm644 "$ROOT/config/branding/os-release" "$MNT/usr/lib/os-release"
sudo chroot "$MNT" /usr/bin/ldconfig
sudo chroot "$MNT" chsh -s /usr/bin/zsh root || true

echo "==> Ready: $OUT"
