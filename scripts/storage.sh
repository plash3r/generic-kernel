#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

command="${1:-create}"
size="${2:-16M}"
mkdir -p build

case "$command" in
  create)
    image=build/generic-storage.img
    if [[ -e "$image" || -L "$image" ]]; then
      echo "$image already exists" >&2
      exit 1
    fi
    options=()
    ;;
  fixture)
    image=build/generic-storage-fixture.img
    options=(--smoke-fixture)
    ;;
  *)
    echo "usage: $0 [create|fixture] [SIZE]" >&2
    exit 2
    ;;
esac

temp="$(mktemp build/.generic-storage.XXXXXXXX)"
trap 'rm -f -- "$temp"' EXIT
truncate -s "$size" "$temp"
tools/mkfs.genericfs "$temp" --force "${options[@]}"
if [[ "$command" == create ]]; then
  ln -T -- "$temp" "$image"
else
  mv -fT -- "$temp" "$image"
fi
echo "created $image ($size)"
