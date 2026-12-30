# Build a wasm-bindgen crate that has its own workspace, and write its optimized web package.
[private]
wasm-package crate name out flags="":
	#!/usr/bin/env bash
	set -euo pipefail
	for tool in wasm-bindgen wasm-opt; do
		command -v "$tool" >/dev/null || { echo "building {{ crate }} requires $tool; use nix develop .#demo" >&2; exit 1; }
	done
	python just/rattle.py check
	# Panic locations embed source paths. The last matching prefix wins, so go from general to specific.
	remap="--remap-path-prefix=$HOME=/home"
	remap+=" --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
	remap+=" --remap-path-prefix=$PWD=/kodecs"
	# Not --locked: a codec release bumps a path version this lockfile records. Registry pins still hold.
	RUSTFLAGS="${RUSTFLAGS:-} {{ flags }} $remap" cargo build --manifest-path {{ crate }}/Cargo.toml --target wasm32-unknown-unknown --release
	wasm-bindgen {{ crate }}/target/wasm32-unknown-unknown/release/{{ name }}.wasm --out-dir {{ out }} --target web
	wasm-opt -Oz --strip-debug --strip-producers {{ out }}/{{ name }}_bg.wasm -o {{ out }}/optimized.wasm
	mv {{ out }}/optimized.wasm {{ out }}/{{ name }}_bg.wasm

# Build the isolated WASM package and static site. Run this in nix develop .#demo.
[doc("Build the static browser demo and its optimized WASM package.")]
demo-build:
	#!/usr/bin/env bash
	set -euo pipefail
	for tool in brotli bun; do
		command -v "$tool" >/dev/null || { echo "just demo-build requires $tool; use nix develop .#demo --command just demo-build" >&2; exit 1; }
	done
	rm -rf demo/dist
	mkdir -p demo/dist/pkg
	cp -a demo/web/. site/public/favicon.svg demo/dist/
	bun install --cwd demo --frozen-lockfile
	cp rattle/kodecs_h265/LICENSE demo/dist/assets/kodecs-h265.txt
	cp rattle/kodecs_h265/LICENSE-rbsp-MIT demo/dist/assets/kodecs-h265-rbsp.txt
	cp kodecs-mp4/LICENSE-MIT demo/dist/assets/kodecs-mp4.txt
	cp kodecs-opus/LICENSE demo/dist/assets/kodecs-opus.txt
	cp LICENSE-MIT demo/dist/assets/kodecs.txt
	just wasm-package demo/wasm kodecs_demo_wasm demo/dist/pkg
	raw=$(wc -c < demo/dist/pkg/kodecs_demo_wasm_bg.wasm)
	# Only measured: the static host compresses responses itself.
	compressed=$(brotli -q 11 -c demo/dist/pkg/kodecs_demo_wasm_bg.wasm | wc -c)
	printf '{"raw":%s,"brotli":%s}\n' "$raw" "$compressed" > demo/dist/bundle-size.json

# Smoke-test all three tabs in headless Chromium. The test starts only a local static file server.
[doc("Run the headless Chromium smoke test for all demo tabs.")]
demo-test: demo-build
	bun demo/tests/smoke.js
