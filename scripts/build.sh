#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

mode="${1:-release}"
case "$mode" in
  release|normal) image=generic-uefi.img ;;
  debug) image=generic-debug-uefi.img ;;
  smoke) image=generic-smoke-uefi.img ;;
  *) echo "usage: $0 [release|debug|smoke]" >&2; exit 2 ;;
esac

kernel="$(bash scripts/build-kernel.sh "$mode")"
ramdisk="$(bash scripts/build-userspace.sh "$mode")"
cargo run --locked -p generic-image --release -- uefi "$kernel" "$ramdisk" "build/$image"
