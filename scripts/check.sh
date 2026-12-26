#!/usr/bin/env bash
# Everything CI checks: formatting, lints (warnings are errors) and all tests, then the desktop
# app (UI type-check + build, Rust lints) when its npm packages are installed.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
if [ -d apps/desktop/node_modules ]; then
  (cd apps/desktop && npm run --silent build >/dev/null)
  cargo clippy -p savant-desktop --locked -- -D warnings
else
  echo "Skipping the desktop app (run npm install in apps/desktop to check it too)."
fi
