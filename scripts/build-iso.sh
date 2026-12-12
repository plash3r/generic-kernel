#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

mode="${1:-release}"
case "$mode" in
  release|normal) stem=generic ;;
  debug) stem=generic-debug ;;
  smoke) stem=generic-smoke ;;
  *) echo "usage: $0 [release|debug|smoke]" >&2; exit 2 ;;
esac

for tool in nasm xorriso; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "$tool not found; install nasm and xorriso" >&2
    exit 1
  fi
done

if [[ -n "${GENERIC_ALPINE_ROOT:-}" && "$stem" == generic ]]; then
  stem=generic-alpine
fi
kernel="$(bash scripts/build-kernel.sh "$mode")"
ramdisk="$(bash scripts/build-userspace.sh "$mode")"
uefi="build/${stem}-uefi.img"
bios="build/${stem}-bios.img"
chain="build/${stem}-eltorito-bios-mbr.bin"
iso="build/${stem}.iso"

cargo run --locked -p generic-image --release -- uefi "$kernel" "$ramdisk" "$uefi"
cargo run --locked -p generic-image --release -- bios "$kernel" "$ramdisk" "$bios"
nasm -f bin arch/x86_64/eltorito_chain.asm -o "$chain"
python3 tools/uefi_iso.py "$uefi" "$bios" "$chain" "$iso"

echo "Generic hybrid BIOS + UEFI ISO: $iso"
