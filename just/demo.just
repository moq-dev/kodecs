# Build the isolated WASM package and static site. Run this in nix develop .#demo.
[doc("Build the static browser demo and its optimized WASM package.")]
demo-build:
	#!/usr/bin/env bash
	set -euo pipefail
	for tool in wasm-bindgen wasm-opt brotli bun; do
		command -v "$tool" >/dev/null || { echo "just demo-build requires $tool; use nix develop .#demo --command just demo-build" >&2; exit 1; }
	done
	python just/rattle.py check
	# Panic locations embed source paths. The last matching prefix wins, so go from general to specific.
	remap="--remap-path-prefix=$HOME=/home"
	remap+=" --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
	remap+=" --remap-path-prefix=$PWD=/kodecs"
	# Not --locked: a codec release bumps a path version this lockfile records. Registry pins still hold.
	RUSTFLAGS="${RUSTFLAGS:-} $remap" cargo build --manifest-path demo/wasm/Cargo.toml --target wasm32-unknown-unknown --release
	rm -rf demo/dist
	mkdir -p demo/dist/pkg
	cp -a demo/web/. demo/dist/
	bun install --cwd demo --frozen-lockfile
	cp rattle/kodecs_h265/LICENSE demo/dist/assets/kodecs-h265.txt
	cp rattle/kodecs_h265/LICENSE-rbsp-MIT demo/dist/assets/kodecs-h265-rbsp.txt
	cp kodecs-mp4/LICENSE-MIT demo/dist/assets/kodecs-mp4.txt
	cp kodecs-opus/LICENSE demo/dist/assets/kodecs-opus.txt
	cp LICENSE-MIT demo/dist/assets/kodecs.txt
	wasm-bindgen demo/wasm/target/wasm32-unknown-unknown/release/kodecs_demo_wasm.wasm --out-dir demo/dist/pkg --target web
	wasm-opt -Oz --strip-debug --strip-producers demo/dist/pkg/kodecs_demo_wasm_bg.wasm -o demo/dist/pkg/kodecs_demo_wasm_bg.optimized.wasm
	mv demo/dist/pkg/kodecs_demo_wasm_bg.optimized.wasm demo/dist/pkg/kodecs_demo_wasm_bg.wasm
	raw=$(wc -c < demo/dist/pkg/kodecs_demo_wasm_bg.wasm)
	# Only measured: the static host compresses responses itself.
	compressed=$(brotli -q 11 -c demo/dist/pkg/kodecs_demo_wasm_bg.wasm | wc -c)
	printf '{"raw":%s,"brotli":%s}\n' "$raw" "$compressed" > demo/dist/bundle-size.json

# Smoke-test all three tabs in headless Chromium. The test starts only a local static file server.
[doc("Run the headless Chromium smoke test for all demo tabs.")]
demo-test: demo-build
	bun demo/tests/smoke.js
