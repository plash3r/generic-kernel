#!/usr/bin/env bash
# Optional upstream integration test. The standard build stays offline.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
elf="$work/busybox"
if [[ -n "${GENERIC_BUSYBOX_ELF:-}" ]]; then
    cp "$GENERIC_BUSYBOX_ELF" "$elf"
else
    curl -fsSL --retry 3 -o "$work/busybox.apk" \
        https://dl-cdn.alpinelinux.org/alpine/v3.22/main/x86_64/busybox-static-1.37.0-r21.apk
    echo "e2a8dd5f0d83411b35cb0d6940e160d43060e8687379757ef9f7ad610955f99b  $work/busybox.apk" | sha256sum -c -
    tar -xizOf "$work/busybox.apk" bin/busybox.static > "$elf"
fi
echo "f4da89750171ad460aba91b10594106f729ac0ea168de6f63ef9a2f47948a063  $elf" | sha256sum -c -
GENERIC_BUSYBOX_ELF="$elf" bash scripts/build.sh smoke
python3 scripts/run.py --smoke | tee build/busybox.log
python3 - <<'PY'
from pathlib import Path
lines = Path("build/busybox.log").read_bytes().splitlines()
expected = [b"GENERIC BUSYBOX: echo", b"abcd", b"GENERIC BUSYBOX: shell /bin", b"generic",
            b"GENERIC BUSYBOX: children reaped"]
start = lines.index(expected[0])
if lines[start:start + len(expected)] != expected:
    raise SystemExit("Unexpected BusyBox output in build/busybox.log")
PY
