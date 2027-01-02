#!/usr/bin/env bash
# Build independent stripped SIMD modules for size and time measurements.
set -euo pipefail
cd "$(dirname "$0")/.."
export AAC_WASM_BENCH=$PWD/.tmp/aac-bench
mkdir -p "$AAC_WASM_BENCH"
target=wasm32-unknown-unknown
dir=${CARGO_TARGET_DIR:-target}/$target/release
RUSTFLAGS="-C target-feature=+simd128" cargo build --locked --release -p kodecs-aac --features internals --target "$target"
for stage in lc planar sbr ps20 ps v1 v20 v2 enc1 enc2 enc6; do
    AAC_STAGE=$stage rustc --edition 2024 -O --target "$target" -C target-feature=+simd128 -C strip=symbols \
        --extern kodecs_aac="$dir/libkodecs_aac.rlib" -L "dependency=$dir/deps" \
        -L "dependency=${CARGO_TARGET_DIR:-target}/release/deps" \
        kodecs-aac-harness/web/bench.rs -o "$AAC_WASM_BENCH/$stage.wasm"
done
wc -c "$AAC_WASM_BENCH"/*.wasm
swole bench --all-details --report "$AAC_WASM_BENCH/report.json" -- -p kodecs-aac-harness --bench decode
