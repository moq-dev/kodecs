# Build kodecs.kixel.me in site/dist: the page, the codec behind its logo, and the browser lab in lab/.
[doc("Build kodecs.kixel.me, browser lab included, in site/dist.")]
site-build: demo-build
	#!/usr/bin/env bash
	set -euo pipefail
	rm -rf site/dist
	mkdir -p site/dist/pkg
	cp -a site/public/. site/dist/
	cp -a demo/dist site/dist/lab
	just wasm-package site/wasm kodecs_site_wasm site/dist/pkg "-C target-feature=+simd128"
	# Its links are relative to this repository.
	sed -E 's#\]\(([^):]+)\)#](https://raw.githubusercontent.com/moq-dev/kodecs/main/\1)#g' llms.txt > site/dist/llms.txt

# Needs no network. `just site-test` checks what the page says against this repository.
[doc("Test the built kodecs.kixel.me in headless Chromium.")]
site-test: site-build
	python site/check.py
	bun demo/tests/site.js

# Push site/dist, as .github/workflows/site.yml does from main. Test it first: `just site-test`.
[doc("Publish site/dist to https://kodecs.kixel.me.")]
deploy-site:
	nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy --config site/wrangler.jsonc
