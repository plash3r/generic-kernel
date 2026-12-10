#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

case "${1:-}" in
  create)
    image=build/generic-rootfs.img
    if [[ -e "$image" || -L "$image" ]]; then
      echo "$image already exists" >&2
      exit 1
    fi
    archive="$(GENERIC_ROOT_PARTITION= bash scripts/build-userspace.sh release)"
    stage="$(mktemp -d build/.generic-rootfs.XXXXXXXX)"
    trap 'rm -rf -- "$stage"' EXIT
    tools/mkfs.genericfs "$stage/root.img" --size-bytes "${2:-16777216}" --initramfs "$archive"
    ln -T -- "$stage/root.img" "$image"
    printf 'created %s\n' "$image"
    ;;
  boot)
    kernel="$(bash scripts/build-kernel.sh release)"
    archive="$(GENERIC_ROOT_PARTITION="${2:-0}" bash scripts/build-userspace.sh release)"
    cargo run --locked -p generic-image --release -- uefi "$kernel" "$archive" build/generic-root-uefi.img
    ;;
  *)
    echo "usage: $0 create [SIZE_BYTES] | boot [PARTITION_NUMBER]" >&2
    exit 2
    ;;
esac
