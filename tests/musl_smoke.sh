#!/usr/bin/env bash
# Optional upstream integration test.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
elf="$work/ld-musl-x86_64.so.1"
if [[ -n "${GENERIC_MUSL_ELF:-}" ]]; then
    cp "$GENERIC_MUSL_ELF" "$elf"
else
    curl -fsSL --retry 3 -o "$work/musl.apk" \
        https://dl-cdn.alpinelinux.org/alpine/v3.22/main/x86_64/musl-1.2.5-r13.apk
    echo "359890bc7c4dc5fee7a85192de60a471c987e4664767288578beca60a44db2c8  $work/musl.apk" | sha256sum -c -
    tar -xizOf "$work/musl.apk" lib/ld-musl-x86_64.so.1 > "$elf"
fi
echo "6600020aec4ea506e4310a4f48ce8a998e85885d90863bade0e7344dcb067552  $elf" | sha256sum -c -
chmod u+x "$elf"
GENERIC_MUSL_ELF="$elf" bash scripts/build.sh smoke
status=0
"$elf" build/userspace/smoke/musl-probe || status=$?
test "$status" = 43
python3 scripts/run.py --smoke | tee build/musl.log
grep -Fx 'LINUX ABI: musl dynamic program verified' build/musl.log
grep -Fx 'GENERIC UAPI: musl child reaped' build/musl.log
