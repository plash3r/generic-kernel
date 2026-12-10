#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

mode="${1:-release}"
case "$mode" in
  release|normal) mode=release ;;
  debug|smoke) ;;
  *) echo "usage: $0 [release|debug|smoke]" >&2; exit 2 ;;
esac

out="build/userspace/$mode"
mkdir -p "$out"
binaries=()
if [[ "$mode" == smoke ]]; then
  "${CLANG:-clang}" -target x86_64-unknown-none -ffreestanding -fno-stack-protector \
    -mno-red-zone -c userspace/bootstrap/init.S -o "$out/init.o"
  "${LLD:-ld.lld}" -m elf_x86_64 -T userspace/bootstrap/user.ld -o "$out/init" "$out/init.o"
  binaries+=(--init "$out/init")
  for fault in illegal divide page; do
    "${CLANG:-clang}" -target x86_64-unknown-none -mno-red-zone -D"FAULT_${fault}" \
      -c userspace/bootstrap/fault.S -o "$out/fault-$fault.o"
    "${LLD:-ld.lld}" -m elf_x86_64 -T userspace/bootstrap/user.ld \
      -o "$out/fault-$fault" "$out/fault-$fault.o"
    binaries+=(--binary "fault-$fault" "$out/fault-$fault")
  done
  for length in long short; do
    "${CLANG:-clang}" -target x86_64-unknown-none -mno-red-zone -D"PREEMPT_${length}" \
      -c userspace/bootstrap/preempt.S -o "$out/preempt-$length.o"
    "${LLD:-ld.lld}" -m elf_x86_64 -T userspace/bootstrap/user.ld \
      -o "$out/preempt-$length" "$out/preempt-$length.o"
    binaries+=(--binary "preempt-$length" "$out/preempt-$length")
  done
  user_target="$out/target"
  cargo build --locked -p generic-system --target x86_64-unknown-none \
    --target-dir "$user_target" --release --features smoke --bin generic-uapi-probe >&2
  binaries+=(--binary uapi-probe "$user_target/x86_64-unknown-none/release/generic-uapi-probe")
else
  user_target="$out/target"
  cargo build --locked -p generic-system --target x86_64-unknown-none \
    --target-dir "$user_target" --release >&2
  user_elf="$user_target/x86_64-unknown-none/release"
  binaries+=(--init "$user_elf/generic-init" --binary sh "$user_elf/generic-shell")
  if [[ "${GENERIC_GUI:-auto}" != off ]]; then
    gui="${GENERIC_GUI_ELF:-}"
    if [[ -z "$gui" && ( -n "${GENERIC_GUI_ROOT:-}" || -f ../generic-gui/Cargo.toml || -f .deps/generic-gui/Cargo.toml ) ]]; then
      gui="$(bash scripts/gui.sh)"
    fi
    if [[ -n "$gui" ]]; then
      binaries+=(--gui "$gui")
    fi
  fi
fi
python3 tools/initramfs.py initramfs "$out/initramfs.gir" "${binaries[@]}"
printf '%s\n' "$out/initramfs.gir"
