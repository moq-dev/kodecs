#!/usr/bin/env bash
# Measure the standalone kodecs-opus WASM probe. Run from the workspace bench shell:
#   nix develop .#bench --command ./kodecs-opus-harness/wasm-bench.sh
set -euo pipefail

command -v wasm-opt >/dev/null || { echo 'wasm-opt is required from the bench shell' >&2; exit 1; }
command -v brotli >/dev/null || { echo 'brotli is required from the bench shell' >&2; exit 1; }
command -v node >/dev/null || { echo 'node is required' >&2; exit 1; }

target_dir=${CARGO_TARGET_DIR:-target}
probe="$target_dir/wasm32-unknown-unknown/release/examples/wasm_bench.wasm"
optimized=$(mktemp)
compressed=$(mktemp)
trap 'rm -f "$optimized" "$compressed"' EXIT

for flags in '' '-C target-feature=+simd128'; do
	if [[ -n $flags ]]; then name=simd128; else name=scalar; fi
	RUSTFLAGS="$flags" cargo build --locked --release -p kodecs-opus-harness --example wasm_bench --target wasm32-unknown-unknown
	wasm-opt -Oz -o "$optimized" "$probe"
	brotli -f -q 11 -o "$compressed" "$optimized"
	echo "$name: $(wc -c < "$compressed") bytes Brotli; median ms per second of audio:"
	node - "$optimized" <<'NODE'
const wasm = require('node:fs').readFileSync(process.argv[2]);
const { exports } = new WebAssembly.Instance(new WebAssembly.Module(wasm));
const calls = ['decode', 'decode_i16', 'encode', 'encode_i16'];
console.log(['stream'.padEnd(16), ...calls.map((call) => call.padStart(10))].join(' '));
for (let index = 0, seconds; (seconds = exports.wasm_bench_prepare(index)) > 0; index++) {
	const name = new Uint8Array(exports.memory.buffer, exports.wasm_bench_name(), exports.wasm_bench_name_len());
	const row = calls.map((call) => {
		const run = exports[`wasm_bench_${call}`];
		// V8 tiers up on the first runs.
		for (let i = 0; i < 5; i++) run();
		const times = Array.from({ length: 15 }, () => {
			const start = performance.now();
			run();
			return performance.now() - start;
		}).sort((a, b) => a - b);
		return (times[7] / seconds).toFixed(3).padStart(10);
	});
	console.log([new TextDecoder().decode(name).padEnd(16), ...row].join(' '));
}
NODE
done
