#!/usr/bin/env bash
set -euo pipefail

browser_dir="$(cd "$(dirname "$0")" && pwd)"
consumer_dir="$(cd "$browser_dir/.." && pwd)"

cargo +1.97.0 build \
  --manifest-path "$consumer_dir/Cargo.toml" \
  --target wasm32-unknown-unknown \
  --release \
  --locked

wasm-bindgen \
  "$consumer_dir/target/wasm32-unknown-unknown/release/object_store_wasm_browser.wasm" \
  --target web \
  --out-dir "$browser_dir/pkg" \
  --out-name object_store_wasm_browser

node "$browser_dir/check-policy.mjs"
