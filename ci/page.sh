#!/usr/bin/env bash
# Builds the phone's page.
#
# Compiles openclank-page to WebAssembly, writes its loader with
# wasm-bindgen, and keeps each gzipped beside the page's HTML, where the
# relay embeds and serves them. Paths are remapped, so the build is the
# same on any machine with the pinned toolchain and wasm-bindgen 0.2.130,
# the version in Cargo.lock. The producers section is removed because
# wasm-bindgen writes its own build into it: the release binary adds its
# commit and one built from crates.io doesn't.
#
# Usage: ci/page.sh [--check]
# With --check it writes nothing and fails if the committed page isn't
# what its sources build.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
page="$root/crates/openclank/src/relay/page"
build=$(mktemp -d)
trap 'rm -rf "$build"' EXIT

# RUSTFLAGS replaces the target's flags in .cargo/config.toml, so the flag
# that picks the browser's random source is given again.
export RUSTFLAGS="--cfg getrandom_backend=\"wasm_js\" --remap-path-prefix=$root=/openclank --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$build=/build"
cargo build -p openclank-page --target wasm32-unknown-unknown --profile page --locked \
    --target-dir "$build/target"
wasm-bindgen --target web --no-typescript --remove-producers-section --out-dir "$build/pkg" \
    "$build/target/wasm32-unknown-unknown/page/openclank_page.wasm"

for file in openclank_page.js openclank_page_bg.wasm; do
    if [ "${1:-}" = --check ]; then
        if ! gunzip -c "$page/$file.gz" | cmp -s - "$build/pkg/$file"; then
            echo "page: $file isn't what its sources build; run ci/page.sh and commit the result" >&2
            exit 1
        fi
    else
        gzip -9 -n -c "$build/pkg/$file" > "$page/$file.gz"
    fi
done
