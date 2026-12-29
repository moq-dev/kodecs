#!/usr/bin/env bash
# Replay the Rattle cases in native Rust and in both bare wasm32 dispatch modes.
set -euo pipefail

cargo test --locked -p kodecs-aec-harness --example parity
cargo test --locked --release -p kodecs-aec-harness --example parity
for flags in '--cfg mir2rs_scalar' '-C target-feature=+simd128'; do
	RUSTFLAGS="$flags" cargo build --locked --release -p kodecs-aec-harness --example parity --target wasm32-unknown-unknown
	node -e '
		const wasm = require("node:fs").readFileSync(process.argv[1]);
		const binary = new WebAssembly.Module(wasm);
		const instance = new WebAssembly.Instance(binary);
		process.exitCode = instance.exports.main();
	' "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/examples/parity.wasm"
	echo "wasm32 $flags passed"
done
