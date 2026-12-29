#!/usr/bin/env bash
# From the workspace dev shell. A failed assertion traps inside wasm.
set -euo pipefail
cargo test --locked -p kodecs-aac-harness --example parity
cargo test --locked --release -p kodecs-aac-harness --example parity
for flags in '--cfg mir2rs_scalar' '-C target-feature=+simd128'; do
    RUSTFLAGS="$flags" cargo build --locked --release -p kodecs-aac-harness --example parity --target wasm32-unknown-unknown
    node -e '
        const wasm = require("fs").readFileSync(process.argv[1]);
        const binary = new WebAssembly.Module(wasm);
        const instance = new WebAssembly.Instance(binary);
        process.exitCode = instance.exports.main(0, 0);
    ' "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/examples/parity.wasm"
    echo "wasm32 $flags passed"
done
