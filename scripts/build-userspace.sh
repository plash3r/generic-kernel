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
    -mno-red-zone -c tests/userspace/init.S -o "$out/init.o"
  "${LLD:-ld.lld}" -m elf_x86_64 -T tests/userspace/user.ld -o "$out/init" "$out/init.o"
  binaries+=(--init "$out/init")
  "${CLANG:-clang}" -target x86_64-linux-gnu -c tests/userspace/linux.S -o "$out/linux.o"
  "${LLD:-ld.lld}" -m elf_x86_64 -static -o "$out/linux-probe" "$out/linux.o"
  binaries+=(--binary linux-probe "$out/linux-probe")
  if [[ -n "${GENERIC_MUSL_ELF:-}" ]]; then
    "${CLANG:-clang}" -target x86_64-linux-musl -c tests/userspace/musl.S -o "$out/musl-crt.o"
    defines=()
    libraries=()
    if [[ -n "${GENERIC_ZLIB_ELF:-}" ]]; then
      defines+=(-DTEST_ZLIB)
      libraries+=("$GENERIC_ZLIB_ELF")
      if [[ -n "${GENERIC_LIBRARY_ROOT:-}" ]]; then
        defines+=(-DTEST_ZLIB_LINK)
        binaries+=(--overlay "$GENERIC_LIBRARY_ROOT")
      else
        binaries+=(--library libz.so.1 "$GENERIC_ZLIB_ELF")
      fi
    fi
    "${CLANG:-clang}" -target x86_64-linux-musl "${defines[@]}" -fPIE -ffreestanding -fno-stack-protector \
      -c tests/userspace/musl.c -o "$out/musl.o"
    "${LLD:-ld.lld}" -pie --dynamic-linker /lib/ld-musl-x86_64.so.1 \
      -o "$out/musl-probe" "$out/musl-crt.o" "$out/musl.o" "${libraries[@]}" "$GENERIC_MUSL_ELF"
    binaries+=(--binary musl-probe "$out/musl-probe" --musl-interpreter "$GENERIC_MUSL_ELF")
  fi
  if [[ -n "${GENERIC_BUSYBOX_ELF:-}" ]]; then
    binaries+=(--binary busybox "$GENERIC_BUSYBOX_ELF")
  fi
  for fault in illegal divide page; do
    "${CLANG:-clang}" -target x86_64-unknown-none -mno-red-zone -D"FAULT_${fault}" \
      -c tests/userspace/fault.S -o "$out/fault-$fault.o"
    "${LLD:-ld.lld}" -m elf_x86_64 -T tests/userspace/user.ld \
      -o "$out/fault-$fault" "$out/fault-$fault.o"
    binaries+=(--binary "fault-$fault" "$out/fault-$fault")
  done
  for length in long short; do
    "${CLANG:-clang}" -target x86_64-unknown-none -mno-red-zone -D"PREEMPT_${length}" \
      -c tests/userspace/preempt.S -o "$out/preempt-$length.o"
    "${LLD:-ld.lld}" -m elf_x86_64 -T tests/userspace/user.ld \
      -o "$out/preempt-$length" "$out/preempt-$length.o"
    binaries+=(--binary "preempt-$length" "$out/preempt-$length")
  done
  user_target="$out/target"
  cargo build --locked -p generic-system --target x86_64-unknown-none \
    --target-dir "$user_target" --release --features smoke --bin generic-uapi-probe >&2
  binaries+=(--binary uapi-probe "$user_target/x86_64-unknown-none/release/generic-uapi-probe")
else
  user_target="$out/target"
  features=()
  if [[ -n "${GENERIC_ALPINE_ROOT:-}" && "$mode" == release ]]; then
    features=(--features alpine-demo)
  fi
  cargo build --locked -p generic-system --target x86_64-unknown-none \
    --target-dir "$user_target" --release "${features[@]}" >&2
  user_elf="$user_target/x86_64-unknown-none/release"
  binaries+=(--init "$user_elf/generic-init" --binary sh "$user_elf/generic-shell")
  if [[ -n "${GENERIC_ALPINE_ROOT:-}" && "$mode" == release ]]; then
    binaries+=(--binary busybox "$GENERIC_ALPINE_ROOT/bin/busybox"
               --musl-interpreter "$GENERIC_ALPINE_ROOT/lib/ld-musl-x86_64.so.1"
               --alpine-release "$GENERIC_ALPINE_ROOT/etc/alpine-release")
  elif [[ "${GENERIC_GUI:-auto}" != off ]]; then
    gui="${GENERIC_GUI_ELF:-}"
    if [[ -z "$gui" && ( -n "${GENERIC_GUI_ROOT:-}" || -f ../generic-gui/Cargo.toml || -f .deps/generic-gui/Cargo.toml ) ]]; then
      gui="$(bash scripts/gui.sh)"
    fi
    if [[ -n "$gui" ]]; then
      binaries+=(--gui "$gui")
    fi
  fi
fi
archive="$out/initramfs.gir"
if [[ -n "${GENERIC_ROOT_PARTITION:-}" ]]; then
  binaries+=(--root-partition "$GENERIC_ROOT_PARTITION")
  archive="$out/persistent-boot.gir"
fi
python3 tools/initramfs.py initramfs "$archive" "${binaries[@]}"
printf '%s\n' "$archive"
