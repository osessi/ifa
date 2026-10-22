#!/usr/bin/env bash
# Clippy of the pure-Rust crates for the Windows and Linux targets, from any host (no linking,
# no C toolchain). Needs the targets: `rustup target add x86_64-pc-windows-msvc
# x86_64-unknown-linux-gnu`. `--fix` applies clippy's suggestions. Stops at the first failure.
# The voice and desktop crates build C code (whisper.cpp, WebKitGTK, aws-lc): CI checks them.
set -euo pipefail
cd "$(dirname "$0")/.."

fix=()
case "${1:-}" in
  "") ;;
  --fix) fix=(--fix --allow-dirty --allow-staged) ;;
  *) echo "usage: $0 [--fix]" >&2; exit 2 ;;
esac

for target in x86_64-pc-windows-msvc x86_64-unknown-linux-gnu; do
  echo "== $target"
  cargo clippy -p ifa-platform -p ifa-screen -p ifa-vault -p ifa-taps \
    --target "$target" --all-targets ${fix[@]+"${fix[@]}"} -- -D warnings
done
