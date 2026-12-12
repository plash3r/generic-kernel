#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

mode="${1:-release}"
case "$mode" in
  release|normal) mode=release; profile=release; features=() ;;
  debug) profile=kernel-debug; features=(--features diagnostics) ;;
  smoke) profile=release; features=(--features smoke) ;;
  *) echo "usage: $0 [release|debug|smoke]" >&2; exit 2 ;;
esac

if [[ "$mode" == release && -n "${GENERIC_ALPINE_ROOT:-}" ]]; then
  features=(--features text-console)
fi
target_dir="target/kernel-$mode"
cargo build --locked -p generic-kernel --target x86_64-unknown-none \
  --target-dir "$target_dir" --profile "$profile" "${features[@]}" >&2
printf '%s\n' "$target_dir/x86_64-unknown-none/$profile/generic-kernel"
