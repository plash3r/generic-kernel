#!/usr/bin/env bash
# Test musl relocation and execution of an unmodified Alpine shared object.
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
tar -xzf "$archive" -C "$work" ./lib/ld-musl-x86_64.so.1
export GENERIC_LIBRARY_ROOT="$work/root"
mkdir "$GENERIC_LIBRARY_ROOT"
tar -xzf "$archive" -C "$GENERIC_LIBRARY_ROOT" ./usr/lib/libz.so.1 ./usr/lib/libz.so.1.3.2
export GENERIC_MUSL_ELF="$work/lib/ld-musl-x86_64.so.1"
export GENERIC_ZLIB_ELF="$GENERIC_LIBRARY_ROOT/usr/lib/libz.so.1"
test "$(readlink "$GENERIC_ZLIB_ELF")" = libz.so.1.3.2
bash scripts/build.sh smoke
probe=build/userspace/smoke/musl-probe
readelf -d "$probe" | grep -F 'Shared library: [libz.so.1]'
status=0
PROBE_LOOP="$work/probe-loop" "$GENERIC_MUSL_ELF" --library-path "$GENERIC_LIBRARY_ROOT/usr/lib" "$probe" || status=$?
test "$status" = 43
python3 scripts/run.py --smoke | tee build/shared-library.log
grep -Fx 'LINUX ABI: Alpine libz symlink verified' build/shared-library.log
grep -Fx 'LINUX ABI: Alpine libz CRC32 verified' build/shared-library.log
grep -Fx 'GENERIC UAPI: musl child reaped' build/shared-library.log
