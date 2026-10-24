#!/bin/sh
# Rust licence check (deny.toml). Needs cargo-deny on PATH, e.g. installed outside the repo:
#   cargo install cargo-deny --locked --root ~/Library/Caches/ifa-build/tools
#   PATH="$HOME/Library/Caches/ifa-build/tools/bin:$PATH" scripts/check-rust-licenses.sh
set -eu
cd "$(dirname "$0")/.."
if ! command -v cargo-deny >/dev/null 2>&1; then
  echo "cargo-deny not found: see the comment at the top of $0" >&2
  exit 1
fi
exec cargo deny --locked check licenses
