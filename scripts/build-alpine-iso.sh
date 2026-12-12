#!/usr/bin/env bash
# Build the interactive Generic console with Alpine's dynamic BusyBox and musl.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive="${ALPINE_MINIROOTFS:-$work/rootfs.tar.gz}"
if [[ -z "${ALPINE_MINIROOTFS:-}" ]]; then
    curl -fsSL --retry 3 -o "$archive" \
        https://dl-cdn.alpinelinux.org/alpine/v3.22/releases/x86_64/alpine-minirootfs-3.22.8-x86_64.tar.gz
fi
echo "2d7f46af9b7e86ad64ebeba3fe9b75b62dd5b259e708afb2ab21268f627696e5  $archive" | sha256sum -c -
tar -xzf "$archive" -C "$work" ./bin/busybox ./lib/ld-musl-x86_64.so.1 ./etc/alpine-release
unset GENERIC_ROOT_PARTITION
GENERIC_ALPINE_ROOT="$work" bash scripts/build-iso.sh normal
