#!/usr/bin/env bash
# Build the Fieldsmith WebAssembly packages:
#   web/src/pkg     single thread (stable toolchain) — loaded when the page is not
#                   cross-origin isolated
#   web/src/pkg-mt  threaded: shared memory + a rayon pool on Web Workers
#                   (wasm-bindgen-rayon). Needs nightly with rust-src for -Z build-std,
#                   and COOP/COEP headers at runtime (web/vite.config.ts, README).
# FIELDSMITH_WASM_ST_ONLY=1 skips the threaded build.
set -euo pipefail
cd "$(dirname "$0")/.."

# Size pass: Binaryen wasm-opt -O3 adds wasm-specific dead-code / size optimisations that
# rustc's LLVM backend does not fully perform (the release profile is opt-level=3 / lto /
# codegen-units=1 for speed). It shrinks the gzip cold-load the budget referee measures.
# OPTIONAL and graceful: applied when wasm-opt is on PATH or installed via `npm i binaryen`
# in web/, skipped with a note otherwise — so the release/F-Droid build (no binaryen) is
# byte-unchanged and reproducible, while the dev workbench gets the smaller wasm.
wasm_opt() { # $1 = wasm path (in-place), $2 = extra feature flags
  local bin
  bin="$(command -v wasm-opt || true)"
  if [[ -z "$bin" && -x web/node_modules/binaryen/bin/wasm-opt ]]; then
    bin=web/node_modules/binaryen/bin/wasm-opt
  fi
  if [[ -z "$bin" ]]; then
    echo "wasm-opt absent — skipping -O3 size pass (install binaryen for the smaller cold-load)" >&2
    return 0
  fi
  "$bin" "$1" -O3 --strip-debug --strip-producers $2 -o "$1.opt"
  mv "$1.opt" "$1"
}

# panic=abort drops unwind landing pads (wasm has no panic catching across the FFI boundary,
# so this is runtime-neutral). The per-crate opt-level=s overrides in Cargo.toml shrink the
# non-solver crates (doc/wasm) while core/solve/field/mesh stay at opt-level=3 for solve speed.
# RUSTFLAGS is APPENDED to any inherited flags so the release APK build's --remap-path-prefix
# (F-Droid byte-identity) is preserved. These are rustc flags / Cargo profile settings — no
# extra tool — so the release/F-Droid build runs the same recipe and stays byte-reproducible.
# Native builds keep panic=unwind (tests catch panics); the verify suite runs the dev profile.
RUSTFLAGS="${RUSTFLAGS:-} -C panic=abort" cargo build --target wasm32-unknown-unknown -p fieldsmith-wasm --release
wasm-bindgen target/wasm32-unknown-unknown/release/fieldsmith_wasm.wasm \
  --out-dir web/src/pkg --target web
wasm_opt web/src/pkg/fieldsmith_wasm_bg.wasm "--enable-bulk-memory --enable-mutable-globals --enable-sign-ext"
echo "wasm (single thread): $(du -h web/src/pkg/fieldsmith_wasm_bg.wasm | cut -f1)"

if [[ "${FIELDSMITH_WASM_ST_ONLY:-}" == 1 ]]; then
  if [[ ! -f web/src/pkg-mt/fieldsmith_wasm.js ]]; then
    mkdir -p web/src/pkg-mt
    cp -r web/src/pkg/* web/src/pkg-mt/
  fi
  exit 0
fi

# Shared, imported memory with a 4 GiB maximum (the wasm32 ceiling); the TLS exports are
# what wasm-bindgen's thread start-up needs. Newer rustc no longer implies these linker
# flags from +atomics, so they are spelled out.
RUSTFLAGS="${RUSTFLAGS:-} -C panic=abort -C target-feature=+atomics,+bulk-memory \
-C link-arg=--shared-memory -C link-arg=--import-memory \
-C link-arg=--max-memory=4294967296 \
-C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size \
-C link-arg=--export=__tls_align -C link-arg=--export=__tls_base" \
  cargo +nightly build --target wasm32-unknown-unknown -Z build-std=panic_abort,std \
  --release -p fieldsmith-wasm --features threads --target-dir target/wasm-mt
wasm-bindgen target/wasm-mt/wasm32-unknown-unknown/release/fieldsmith_wasm.wasm \
  --out-dir web/src/pkg-mt --target web
wasm_opt web/src/pkg-mt/fieldsmith_wasm_bg.wasm "--enable-threads --enable-bulk-memory --enable-mutable-globals --enable-sign-ext"
# The pool helper imports its package as a directory ('../../..'), which only resolves
# with a wasm-pack package.json; point it at the module so Vite/Rollup can bundle it.
sed -i "s|import('../../..')|import('../../../fieldsmith_wasm.js')|" \
  web/src/pkg-mt/snippets/wasm-bindgen-rayon-*/src/workerHelpers.js
grep -q "import('../../../fieldsmith_wasm.js')" \
  web/src/pkg-mt/snippets/wasm-bindgen-rayon-*/src/workerHelpers.js \
  || { echo "workerHelpers.js import rewrite failed" >&2; exit 1; }
echo "wasm (threaded): $(du -h web/src/pkg-mt/fieldsmith_wasm_bg.wasm | cut -f1)"
