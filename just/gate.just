# Download the hash-pinned inputs in inputs/*.txt or one manifest (`-` for stdin).
# Builds and tests read them offline. On Linux, `stage` links test vectors into .inputs/.
[positional-arguments]
[doc("Download and verify all inputs or a single manifest (- for stdin).")]
fetch manifest="" stage="":
	#!/usr/bin/env bash
	set -euo pipefail
	# build.rs's cache_dir() computes the same path; on Windows it reads USERPROFILE.
	home=$HOME
	if command -v cygpath > /dev/null; then
		home=$(cygpath -u "$USERPROFILE")
	fi
	export cache=${XDG_CACHE_HOME:-$home/.cache}/kodecs
	mkdir -p "$cache"
	fetch() {
		set -euo pipefail
		local name=$1 sha256=$2 url=$3
		echo "fetching $name from $url" >&2
		# Global, so the trap still sees it as each `bash -c` exits.
		tmp=$(mktemp -d "$cache/.$sha256.XXXXXX")
		trap 'rm -rf "$tmp"' EXIT
		curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$tmp/archive" "$url"
		echo "$sha256  $tmp/archive" | sha256sum -c --quiet
		mkdir "$tmp/tree"
		case $url in
			# Kept packed: the H.264 conformance zips hold gigabytes of encoder traces no test reads.
			*.zip) mv "$tmp/archive" "$tmp/tree/archive.zip" ;;
			# A bare stream, such as a benchmark clip, kept under one name whatever its URL's.
			*.264) mv "$tmp/archive" "$tmp/tree/stream.264" ;;
			*) tar -xzf "$tmp/archive" -C "$tmp/tree" --strip-components=1 ;;
		esac
		# A concurrent fetch may win the rename; its tree is the same.
		mv -T "$tmp/tree" "$cache/$sha256" 2> /dev/null || [[ -d $cache/$sha256 ]]
	}
	export -f fetch
	# `-` reads stdin: Git Bash rewrites a /dev/stdin argument before just.exe sees it, and its
	# /dev/stdin cannot open the pipe just.exe passes on.
	if [[ -z $1 ]]; then
		manifest=$(cat inputs/*.txt)
	elif [[ $1 == - ]]; then
		manifest=$(cat)
	else
		manifest=$(< "$1")
	fi
	# The ITU serves each connection under 1 MB/s, so its archives download in parallel.
	while read -r name sha256 url; do
		[[ -z $name || $name == \#* || -d $cache/$sha256 ]] || echo "$name $sha256 $url"
	done <<< "$manifest" | xargs -r -n 3 -P 8 bash -c 'fetch "$@"' fetch

	# Publish complete trees inside the workspace, where swole's Linux sandbox lets tests read them
	# and its cache tracks each file. Elsewhere tests read the shared cache.
	if [[ $2 == stage && $(uname -s) == Linux ]]; then
		mkdir -p .inputs
		tmp=$(mktemp -d .inputs/.stage.XXXXXX)
		trap 'rm -rf "$tmp"' EXIT
		while read -r name sha256 url; do
			[[ $name == h264-* || $name == opus-testvectors ]] || continue
			[[ -d .inputs/$sha256 ]] && continue
			cp -al "$cache/$sha256" "$tmp/" 2>/dev/null || cp -a "$cache/$sha256" "$tmp/"
			mv -T "$tmp/$sha256" ".inputs/$sha256" 2>/dev/null || [[ -d .inputs/$sha256 ]]
		done <<< "$manifest"
		# Another crate may be using the other domain, even in a concurrent test run.
		stageable=$(cat inputs/opus.txt inputs/h264-conformance.txt)
		declare -A keep
		while read -r name sha256 url; do
			[[ $name == h264-* || $name == opus-testvectors ]] || continue
			keep[$sha256]=1
		done <<< "$stageable"
		for dir in .inputs/*; do
			sha256=${dir##*/}
			[[ $sha256 =~ ^[0-9a-f]{64}$ && ! ${keep[$sha256]+set} ]] || continue
			rm -rf "$dir"
		done
	fi

# Only kodecs-opus-harness builds a library from downloaded sources.
[private]
[positional-arguments]
fetch-builds *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	if [[ -z $* || " $* " == *" kodecs-opus-harness "* ]]; then
		just fetch inputs/opus.txt
	fi

# Fetch and stage only the fixtures read by the selected tests.
[private]
[positional-arguments]
fetch-tests *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	manifests=()
	if [[ $# == 0 || " $* " == *" kodecs-opus"?(-harness)" "* ]]; then
		manifests+=(inputs/opus.txt)
	fi
	if [[ $# == 0 || " $* " =~ " kodecs-"(h264|h264-harness|vaapi|nvenc)" " ]]; then
		manifests+=(inputs/h264-conformance.txt)
	fi
	if (( ${#manifests[@]} )); then
		cat "${manifests[@]}" | just fetch - stage
	fi

# Lint, format-check, and compile every crate; elsewhere than Windows, `just test` lints the test,
# bench, and example targets in its own build. kodecs-h264-reference compiles on Linux alone, in the
# flake's .#reference-build shell, which skips OpenH264; `just reference` runs it. Each other part
# is a quest.toml task, which `just ci` skips when its inputs match a recorded pass.
[doc("Lint, format-check and compile the workspace.")]
check: quest-check rattle-check lint clippy clippy-reference

[private]
quest-check:
	quest check

[private]
lint:
	#!/usr/bin/env bash
	set -euo pipefail
	python -B just/invariants_test.py
	python -B just/rattle_test.py
	python just/invariants.py
	# Doc examples compile, and run unless they need hardware (`no_run`); an ignored one drifts unseen.
	# grep exits 1 on no match; 0 is a match and 2 an error, and both fail.
	found=0
	grep -rnE --include='*.rs' '```[a-z_,[:space:]]*ignore' kodecs-*/ || found=$?
	if [ "$found" -ne 1 ]; then
		echo 'use no_run, not ignore, for a doc example that cannot run here' >&2
		exit 1
	fi
	# The same discovery as Fuzz rejects ambiguous names before they reach just fuzz.
	bash .github/fuzz-targets.sh > /dev/null
	if ! grep -qF 'fromJSON(needs.discover.outputs.matrix)' .github/workflows/fuzz.yml; then
		echo 'fuzz.yml must use the discovered target matrix' >&2
		exit 1
	fi
	# Nobody sees a scheduled run fail unless report.yml and alert.yml watch it, by its `name:`. A watched
	# name no workflow has, as after a rename, matches nothing.
	names=$(sed -n 's/^name: //p' .github/workflows/*.yml)
	for watcher in .github/workflows/{report,alert}.yml; do
		watched=$(sed -n 's/^      - \([^:]*\)$/\1/p' "$watcher")
		for workflow in $(grep -lE '^[^#]*\bschedule:' .github/workflows/*.yml); do
			if ! grep -qxF "$(sed -n 's/^name: //p' "$workflow")" <<< "$watched"; then
				echo "$workflow has a schedule but is missing from $watcher's workflows" >&2
				exit 1
			fi
		done
		while read -r name; do
			if ! grep -qxF "$name" <<< "$names"; then
				echo "$watcher watches $name, which no workflow is named" >&2
				exit 1
			fi
		done <<< "$watched"
	done
	# The workflow runs only on Linux, and Windows' native jq ends lines with CRLF.
	if ! command -v cygpath > /dev/null; then
		.github/report-run.test/test.sh
		.github/bench-report.test/test.sh
	fi
	cargo fmt --all --check
	cargo shear
	cargo sort --workspace --check
	# The root quick starts are copies of the crates' tested README snippets.
	for crate in kodecs-h264 kodecs-opus; do
		snippet=$(sed -n '/^```rust$/,/^```$/p' "$crate/README.md")
		if ! jq -eRs --arg snippet "$snippet" '$snippet != "" and contains($snippet)' README.md >/dev/null; then
			echo "sync README.md with $crate/README.md's quick start" >&2
			exit 1
		fi
	done
	# Each published crate has a README link. Check every inline local link, including examples.
	crates=$(cargo metadata --no-deps --format-version 1 --locked |
		python -c '
	import json, pathlib, sys, tomllib
	metadata = json.load(sys.stdin)
	with open(".release-plz.toml", "rb") as stream:
		disabled = {entry["name"] for entry in tomllib.load(stream).get("package", []) if entry.get("release") is False}
	root = pathlib.Path(metadata["workspace_root"]).resolve()
	for package in metadata["packages"]:
		if package["publish"] == [] or package["name"] in disabled:
			continue
		path = pathlib.Path(package["manifest_path"]).resolve().parent.relative_to(root)
		print(path.as_posix())
	' | tr -d '\r')
	while read -r path; do
		if ! grep -qF "]($path/README.md)" llms.txt; then
			echo "llms.txt is missing a README link for $path" >&2
			exit 1
		fi
	done <<< "$crates"
	links=$(grep -oE '\]\([^)]+\)' llms.txt | sed -E 's/^\]\(//; s/\)$//; s/#.*//')
	while IFS= read -r path; do
		case $path in ''|*://*) continue ;; esac
		if [[ ! -e $path ]]; then
			echo "llms.txt links to missing path $path" >&2
			exit 1
		fi
	done <<< "$links"

# The packages `just check` and `just test` cover when none are named.
[private]
default-crates:
	#!/usr/bin/env bash
	set -euo pipefail
	cargo metadata --no-deps --format-version 1 --locked |
		jq -r '.workspace_default_members as $ids | .packages[] | select(.id as $id | $ids | index($id)) | .name' |
		tr -d '\r'

# Match the native Cargo units built by swole test, including its Clippy wrapper (part of
# Cargo's unit hash). Even cargo doc runs build scripts, including the C libopus build.
[private]
[positional-arguments]
test-cargo +args:
	#!/usr/bin/env bash
	set -euo pipefail
	profile=(--config 'profile.dev.debug="line-tables-only"')
	if ! command -v cygpath > /dev/null; then
		driver=$(rustc --print sysroot)/bin/clippy-driver
		profile+=(--config 'profile.dev.build-override.debug=0' --config "build.rustc-workspace-wrapper=\"$driver\""
			--config 'build.warnings="deny"')
		case $(uname -s) in
			Linux)
				# Swole appends the remap to the caller's flags only for cacheable Linux builds.
				# Encode the argument so a space in the checkout path does not split it.
				flags=${RUSTFLAGS:-}
				flags=${CARGO_ENCODED_RUSTFLAGS-${flags// /$'\x1f'}}
				export CARGO_ENCODED_RUSTFLAGS="${flags:+$flags$'\x1f'}--remap-path-prefix=$PWD=\${workspace}"
				;;
			Darwin) profile+=(--config 'profile.dev.split-debuginfo="packed"') ;;
		esac
	fi
	exec cargo "$@" "${profile[@]}"

# Every default member, or just the crates named, as quest.toml's task names those a change reaches.
[private]
[positional-arguments]
clippy *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	just fetch-builds "$@"
	# None selects every default member, which leaves out kodecs-h264-reference.
	crates=("$@")
	if [ $# -eq 0 ]; then
		defaults=$(just default-crates)
		mapfile -t crates <<< "$defaults"
	fi
	packages=("${crates[@]/#/--package=}")
	crate_names=" ${crates[*]} "
	selected() { [[ $crate_names == *" $1 "* ]]; }
	# Elsewhere `just test` lints every target in swole test's build, which this would only repeat.
	if command -v cygpath > /dev/null; then
		cargo clippy "${packages[@]}" --all-targets --all-features --locked -- -D warnings
	fi
	# Compile the selected crates for the Windows GNU target. Linux-only FFI crates are empty there,
	# so this catches target-gated syntax and feature regressions without needing a Windows linker.
	if ! command -v cygpath > /dev/null; then
		windows_packages=()
		for crate in "${crates[@]}"; do
			# Their build scripts need a Windows C compiler or Windows copies of their C libraries,
			# which this target-only Rust check deliberately does not provide.
			case "$crate" in
				kodecs-h264-reference|kodecs-opus-harness) continue ;;
				*) windows_packages+=(--package="$crate") ;;
			esac
		done
		if [ ${#windows_packages[@]} -gt 0 ]; then
			RUSTFLAGS="-D warnings" cargo check "${windows_packages[@]}" --target x86_64-pc-windows-gnu \
				--lib --tests --all-features --locked
			RUSTDOCFLAGS="-D warnings" cargo doc "${windows_packages[@]}" --target x86_64-pc-windows-gnu \
				--no-deps --all-features --locked
		fi
	fi
	# The only merge-queue build of these crates' Android and Apple code, which other targets leave
	# out. It needs neither the NDK nor Xcode: their bindings carry no headers, and a check never links.
	if ! command -v cygpath > /dev/null; then
		if selected kodecs-mediacodec; then
			cargo clippy --package=kodecs-mediacodec --target aarch64-linux-android \
				--lib --tests --all-features --locked -- -D warnings
		fi
		if selected kodecs-videotoolbox; then
			RUSTFLAGS="-D warnings" cargo check --package=kodecs-videotoolbox --target aarch64-apple-darwin \
				--lib --tests --all-features --locked
		fi
	fi
	# On non-x86-64 hosts (including the ARM64 merge queue), `just test` skips running x86-64 SSE2
	# tests. Cross-check the selected AVX2/SSE2 crates and harnesses with `--cfg mir2rs_test_sets`
	# in one shared x86-64 Windows GNU clippy pass (no cross C linker needed), and check
	# `kodecs-opus-harness`'s `sse2` test natively since its build script compiles C libopus for
	# the host target.
	if ! command -v cygpath > /dev/null && [[ $(uname -m) != x86_64 ]]; then
		mir2rs_x86=()
		for crate in kodecs-aac kodecs-aac-harness kodecs-aec kodecs-h264 kodecs-h264-harness \
			kodecs-h265 kodecs-opus kodecs-yuv; do
			if selected "$crate"; then mir2rs_x86+=(--package="$crate"); fi
		done
		if [ ${#mir2rs_x86[@]} -gt 0 ]; then
			RUSTFLAGS="--cfg mir2rs_test_sets" cargo clippy "${mir2rs_x86[@]}" \
				--target x86_64-pc-windows-gnu --lib --tests --examples --all-features --locked -- -D warnings
		fi
		if selected kodecs-opus-harness; then
			RUSTFLAGS="--cfg mir2rs_test_sets" cargo clippy --package=kodecs-opus-harness \
				--test=sse2 --locked -- -D warnings
		fi
	fi
	# kodecs-h264's syntax alone, as kodecs-mpegts takes it, which the workspace's feature
	# unification would otherwise hide.
	syntax=()
	for crate in kodecs-h264 kodecs-h265 kodecs-mpegts; do
		if selected "$crate"; then syntax+=(--package="$crate"); fi
	done
	if [ ${#syntax[@]} -gt 0 ]; then
		cargo clippy "${syntax[@]}" --no-default-features --locked -- -D warnings
	fi
	# Apart, as it adds kodecs-h264's `dpb`.
	if selected kodecs-vaapi; then
		cargo clippy -p kodecs-vaapi --no-default-features --locked -- -D warnings
	fi
	# Its decoded picture buffer alone, and its decoder without the encoder, tests included, so
	# neither reaches into what it leaves out.
	if selected kodecs-h264; then
		cargo clippy -p kodecs-h264 --all-targets --no-default-features --features dpb --locked -- -D warnings
		cargo clippy -p kodecs-h264 --all-targets --no-default-features --features decode --locked -- -D warnings
	fi
	if selected kodecs-h265; then
		cargo clippy -p kodecs-h265 --all-targets --no-default-features --features decode --locked -- -D warnings
	fi
	# Every pure-Rust crate, and those with SIMD kernels under +simd128 too.
	if ! command -v cygpath > /dev/null; then
		wasm=()
		simd=()
		for crate in kodecs-aac kodecs-aec kodecs-flv kodecs-h264 kodecs-h265 kodecs-mp4 kodecs-mpegts \
			kodecs-opus kodecs-rtmp kodecs-rtsp kodecs-srt kodecs-webrtc kodecs-yuv; do
			selected "$crate" || continue
			wasm+=(--package="$crate")
			case $crate in
				kodecs-aac | kodecs-aec | kodecs-h264 | kodecs-h265 | kodecs-opus | kodecs-yuv) simd+=(--package="$crate") ;;
			esac
		done
		if [ ${#wasm[@]} -gt 0 ]; then
			RUSTFLAGS="-D warnings" cargo check "${wasm[@]}" --target wasm32-unknown-unknown --locked
		fi
		if [ ${#simd[@]} -gt 0 ]; then
			RUSTFLAGS="-D warnings -C target-feature=+simd128" cargo check "${simd[@]}" --target wasm32-unknown-unknown --locked
		fi
		# Keep these apart so Cargo cannot unify them with the default encoder features.
		if selected kodecs-h264; then
			RUSTFLAGS="-D warnings" cargo check -p kodecs-h264 --target wasm32-unknown-unknown --no-default-features --locked
			RUSTFLAGS="-D warnings" cargo check -p kodecs-h264 --target wasm32-unknown-unknown --no-default-features --features decode --locked
			RUSTFLAGS="-D warnings -C target-feature=+simd128" cargo check -p kodecs-h264 --target wasm32-unknown-unknown --no-default-features --features decode --locked
		fi
		if selected kodecs-h265; then
			RUSTFLAGS="-D warnings" cargo check -p kodecs-h265 --target wasm32-unknown-unknown --no-default-features --features decode --locked
			RUSTFLAGS="-D warnings -C target-feature=+simd128" cargo check -p kodecs-h265 --target wasm32-unknown-unknown --no-default-features --features decode --locked
		fi
	fi
	RUSTDOCFLAGS="-D warnings" just test-cargo doc "${packages[@]}" --no-deps --all-features --locked

# Lint its tests and benches for `just check`, without building OpenH264. `just ci` runs
# `just reference` instead, which lints them too. Windows has no Nix for the C libraries it binds,
# and the Linux merge queue covers it.
[private]
clippy-reference:
	#!/usr/bin/env bash
	set -euo pipefail
	if [ "$(uname -s)" = Linux ]; then
		shell=()
		if [ -z "${BINDGEN_EXTRA_CLANG_ARGS:-}" ] || ! pkg-config --exists libavcodec x264 libvmaf; then
			shell=(nix develop .#reference-build --command)
		fi
		exec "${shell[@]}" cargo clippy -p kodecs-h264-reference --all-targets --all-features --locked -- -D warnings
	else
		echo "just check: skipped kodecs-h264-reference, as it needs Nix's FFmpeg, x264, and libvmaf on Linux" >&2
	fi

# Lint and test kodecs-h264-reference, which loads OpenH264 and links libavcodec, x264, and
# libvmaf: it checks both decoders against the conformance streams, cross-checks them on the
# benchmark clips, decodes the H.265 conformance streams, replays the
# differential and h265_differential fuzz targets' corpora, and checks every reference encoder's
# streams on the raw sources against its reconstruction, in the flake's .#reference shell, which
# alone builds OpenH264. The Linux merge queue splits this into `reference-h264` and
# `reference-h265` so single-codec changes only run their own suite; `just reference` runs both.
[doc("Check codecs against reference implementations.")]
reference:
	#!/usr/bin/env bash
	set -euo pipefail
	just reference-h264
	just reference-h265

[private]
reference-h264:
	#!/usr/bin/env bash
	set -euo pipefail
	cat inputs/h264-*.txt | just fetch -
	# Quest shares the host's cores between the tasks it runs at once.
	if [ -n "${QUEST_WORKERS:-}" ]; then export RUST_TEST_THREADS=$QUEST_WORKERS; fi
	shell=()
	if [ -z "${KODECS_OPENH264:-}" ] || ! pkg-config --exists libavcodec x264 libvmaf; then
		shell=(nix develop .#reference --command)
	fi
	exec "${shell[@]}" bash -euo pipefail -c '
		cargo clippy -p kodecs-h264-reference --all-targets --all-features --locked -- -D warnings
		RUSTDOCFLAGS="-D warnings" cargo doc -p kodecs-h264-reference --no-deps --all-features --locked
		cargo test -p kodecs-h264-reference --all-features \
			--lib --examples --benches \
			--test conformance --test clips --test differential --test encode \
			--locked
	'

[private]
reference-h265:
	#!/usr/bin/env bash
	set -euo pipefail
	just fetch inputs/h265-conformance.txt
	# Quest shares the host's cores between the tasks it runs at once.
	if [ -n "${QUEST_WORKERS:-}" ]; then export RUST_TEST_THREADS=$QUEST_WORKERS; fi
	shell=()
	if [ -z "${KODECS_OPENH264:-}" ] || ! pkg-config --exists libavcodec x264 libvmaf; then
		shell=(nix develop .#reference --command)
	fi
	exec "${shell[@]}" bash -euo pipefail -c '
		cargo clippy -p kodecs-h264-reference --all-targets --all-features --locked -- -D warnings
		RUSTDOCFLAGS="-D warnings" cargo doc -p kodecs-h264-reference --no-deps --all-features --locked
		cargo test -p kodecs-h264-reference --test h265_decode --test h265_differential --locked
		# Only this build can force SSE2 on a CPU that has AVX2. On non-x86-64 hosts (including the
		# ARM64 merge queue), still clippy-check `h265_sse2` so it cannot bitrot until Nightly.
		if [[ $(uname -m) == x86_64 ]]; then
			RUSTFLAGS="--cfg mir2rs_test_sets -D warnings" cargo test -p kodecs-h264-reference --test h265_sse2 --locked
		else
			RUSTFLAGS="--cfg mir2rs_test_sets" cargo clippy -p kodecs-h264-reference --test h265_sse2 --locked -- -D warnings
		fi
	'

# Run every crate's tests, doctests included, but kodecs-h264-reference's (`just reference`), or just
# those of the crates named: `just test kodecs-rtmp kodecs-srt`.
# Elsewhere than Windows, swole runs each test binary's tests in parallel batches, sandboxed on
# Linux with a deterministic clock (`swole test --help`). The gate splits these phases into
# separate tasks, while this recipe keeps the user-facing command's complete sequential behavior.
[positional-arguments]
[doc("Run tests and doctests for the selected crates or all default members.")]
test *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	just test-sandboxed "$@"
	just test-host "$@"
	# test-sandboxed already fetched the build inputs for this selection.
	just --no-deps doctest "$@"

# Run the native test binaries, and check kodecs-h264's exported symbols from its library artifact.
# This is separate from host-only tests and doctests so quest can overlap their execution.
[private]
[positional-arguments]
test-sandboxed *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	just fetch-tests "$@"
	crates=("$@")
	if [ $# -eq 0 ]; then
		defaults=$(just default-crates)
		mapfile -t crates <<< "$defaults"
	fi
	packages=("${crates[@]/#/--package=}")
	# swole test is Unix-only, and the Windows Nightly runs this recipe through Git Bash.
	if command -v cygpath > /dev/null; then
		if command -v cargo-nextest > /dev/null; then
			# Nextest discovers targets by passing --list, which Swole's custom bench runners reject.
			# Keep their one-pass smoke check in Cargo after nextest covers the test-bearing targets.
			cargo nextest run "${packages[@]}" --lib --bins --tests --examples --all-features --locked \
				--no-tests=pass --config 'profile.dev.debug="line-tables-only"'
			# Cargo's --bench takes one target name, so run each declared bench target separately.
			benches=$(cargo metadata --no-deps --format-version 1 --locked |
				jq -r --args '.packages[] | .name as $crate | select($ARGS.positional | index($crate)) |
					.targets[] | select(.kind | index("bench")) | [$crate, .name] | @tsv' -- "${crates[@]}" | tr -d '\r')
			while read -r crate bench; do
				[[ -n $crate ]] || continue
				cargo test --package="$crate" --bench="$bench" --all-features --locked \
					--config 'profile.dev.debug="line-tables-only"'
			done <<< "$benches"
		else
			cargo test "${packages[@]}" --all-targets --all-features --locked \
				--config 'profile.dev.debug="line-tables-only"'
		fi
	else
		sandboxed=()
		empty=()
		for crate in "${crates[@]}"; do
			case $(uname -s):$crate in
				# Packages Linux's sandbox cannot run, on the host's clock, files, and environment.
				Linux:kodecs-alsa | Linux:kodecs-pipewire) : ;;
				Linux:*) sandboxed+=(--package="$crate") ;;
				# Empty elsewhere, and swole fails a build with no test, so these are only linted.
				*:kodecs-alsa | *:kodecs-pipewire | *:kodecs-v4l | *:kodecs-vaapi) empty+=(--package="$crate") ;;
				*) sandboxed+=(--package="$crate") ;;
			esac
		done
		# Every target, linted with warnings denied in the same build: naming them runs the
		# harness = false benches once each, to check they still run, and builds the examples, running the tests in them.
		targets=(--lib --bins --tests --benches --examples --all-features --locked)
		if [ ${#sandboxed[@]} -gt 0 ]; then
			swole test ${QUEST_WORKERS:+--jobs "$QUEST_WORKERS"} -- "${sandboxed[@]}" "${targets[@]}"
		fi
		# The scalar translation answers the interpreter's cases too, not just the host's vectors.
		# Native parity examples already ran in `swole test --examples` above; bare wasm32 parity
		# runs in the dedicated cached `wasm-parity` gate task (`just wasm-parity`).
		if [[ " ${crates[*]} " == *" kodecs-aec "* ]]; then
			RUSTFLAGS="--cfg mir2rs_scalar -D warnings" swole test ${QUEST_WORKERS:+--jobs "$QUEST_WORKERS"} -- --package=kodecs-aec --lib --locked
		fi
		if [ ${#empty[@]} -gt 0 ]; then
			cargo clippy "${empty[@]}" "${targets[@]}" -- -D warnings
		fi
	fi
	# Only a build with this cfg can force SSE2 on a CPU that has AVX2. No other build has the switch.
	if [[ $(uname -m) == x86_64 ]]; then
		forced=(swole test ${QUEST_WORKERS:+--jobs "$QUEST_WORKERS"} --)
		if command -v cygpath > /dev/null; then forced=(cargo test); fi
		if [[ " ${crates[*]} " == *" kodecs-aac"?(-harness)" "* ]]; then
			RUSTFLAGS="--cfg mir2rs_test_sets -D warnings" "${forced[@]}" --package=kodecs-aac-harness --test=reference --example=parity --locked
		fi
		if [[ " ${crates[*]} " == *" kodecs-h264"?(-harness)" "* ]]; then
			RUSTFLAGS="--cfg mir2rs_test_sets -D warnings" "${forced[@]}" --package=kodecs-h264-harness --test=sse2 --locked
		fi
		if [[ " ${crates[*]} " == *" kodecs-opus"?(-harness)" "* ]]; then
			RUSTFLAGS="--cfg mir2rs_test_sets -D warnings" "${forced[@]}" --package=kodecs-opus-harness --test=sse2 --locked
		fi
	fi
	# An unmangled global symbol in kodecs-h264, such as a `global_asm!` `.globl`, collides when a
	# binary links two of its major versions. Ask Cargo for the rlib even after a Swole cache hit,
	# which can skip the local build entirely.
	if [[ $(uname -s) == Linux && " ${crates[*]} " == *" kodecs-h264 "* ]]; then
		rlib=$(just test-cargo build -p kodecs-h264 --lib --all-features --locked --message-format=json |
			jq -r 'select(.reason == "compiler-artifact" and .target.name == "kodecs_h264" and (.target.kind | index("lib")))
				| .filenames[] | select(endswith(".rlib"))')
		# Exactly one path: none, or a multi-line value, names no file.
		[ -f "$rlib" ] || { echo "just test: expected one kodecs-h264 rlib, got: $rlib" >&2; exit 1; }
		# Assigned apart from the test so an nm failure fails the recipe. Rust's v0 and legacy
		# manglings start with _R and _ZN; rlibs' metadata members have no symbols to report.
		symbols=$(nm --defined-only --extern-only "$rlib" 2> >(grep -v ': no symbols$' >&2))
		unmangled=$(awk '$2 == "T" && $3 !~ /^(_R|_ZN)/' <<< "$symbols")
		if [ -n "$unmangled" ]; then
			echo "just test: kodecs-h264 exports unmangled symbols:" >&2
			echo "$unmangled" >&2
			exit 1
		fi
	fi

# Run bare wasm32 parity examples in Node (scalar and +simd128) for the selected crates or all
# parity-checked crates. Kept apart from `just test-sandboxed` so the gate caches passes across
# host CPU feature sets and runs wasm32 builds in parallel with native tests.
[positional-arguments]
[doc("Run bare wasm32 parity examples in Node for the selected or all parity crates.")]
wasm-parity *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	crates=("$@")
	if [ $# -eq 0 ]; then
		crates=(
			kodecs-aac-harness
			kodecs-aec-harness
			kodecs-h264-harness
			kodecs-h265
			kodecs-mp4
			kodecs-opus-harness
			kodecs-webrtc
			kodecs-yuv
		)
	fi
	declare -A seen
	for crate in "${crates[@]}"; do
		case "$crate" in
			kodecs-aac | kodecs-aac-harness)
				[[ -z ${seen[aac]:-} ]] || continue
				seen[aac]=1
				just parity kodecs-aac-harness
				;;
			kodecs-aec | kodecs-aec-harness)
				[[ -z ${seen[aec]:-} ]] || continue
				seen[aec]=1
				just parity kodecs-aec-harness
				;;
			kodecs-h264 | kodecs-h264-harness)
				[[ -z ${seen[h264]:-} ]] || continue
				seen[h264]=1
				just parity kodecs-h264-harness
				;;
			kodecs-h265)
				[[ -z ${seen[h265]:-} ]] || continue
				seen[h265]=1
				just parity kodecs-h265 --features internals
				;;
			kodecs-mp4)
				[[ -z ${seen[mp4]:-} ]] || continue
				seen[mp4]=1
				just parity kodecs-mp4
				;;
			kodecs-opus | kodecs-opus-harness)
				[[ -z ${seen[opus]:-} ]] || continue
				seen[opus]=1
				just parity kodecs-opus-harness
				;;
			kodecs-webrtc)
				[[ -z ${seen[webrtc]:-} ]] || continue
				seen[webrtc]=1
				just parity kodecs-webrtc
				;;
			kodecs-yuv)
				[[ -z ${seen[yuv]:-} ]] || continue
				seen[yuv]=1
				just parity kodecs-yuv
				;;
			*)
				echo "just wasm-parity: $crate has no wasm parity check" >&2
				exit 2
				;;
		esac
	done

# Run a crate's `parity` example in Node, built for bare wasm32 with the scalar and then the
# +simd128 kernels. `swole test` runs the same assertions natively. A failed one traps inside wasm.
# It is a recipe since snek reads any shell script in a Rattle crate as one of its proof's sources.
[private]
parity crate *args:
	#!/usr/bin/env bash
	set -euo pipefail
	for flags in '--cfg mir2rs_scalar' '-C target-feature=+simd128'; do
		RUSTFLAGS="$flags" cargo build --locked --profile wasm-parity -p {{ crate }} {{ args }} --example parity --target wasm32-unknown-unknown
		node -e '
			const wasm = require("node:fs").readFileSync(process.argv[1]);
			const instance = new WebAssembly.Instance(new WebAssembly.Module(wasm));
			process.exitCode = instance.exports.main();
		' "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm-parity/examples/parity.wasm"
		echo "{{ crate }}: wasm32 $flags passed"
	done

# Run the tests that need the host clock, devices, or environment. On other platforms these crates
# are linted because the Linux-only host tests cannot run there.
[private]
[positional-arguments]
test-host *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	crates=()
	for crate in "$@"; do
		case "$crate" in
			kodecs-alsa | kodecs-pipewire) crates+=("$crate") ;;
		esac
	done
	if [ $# -eq 0 ]; then crates=(kodecs-alsa kodecs-pipewire); fi
	if [ ${#crates[@]} -eq 0 ]; then exit 0; fi
	packages=()
	for crate in "${crates[@]}"; do packages+=(--package="$crate"); done
	if [[ $(uname -s) == Linux ]]; then
		swole test ${QUEST_WORKERS:+--jobs "$QUEST_WORKERS"} --no-sandbox --real-time --timeout 5m -- "${packages[@]}" \
			--lib --bins --tests --benches --examples --all-features --locked
	else
		cargo clippy "${packages[@]}" --all-targets --all-features --locked -- -D warnings
	fi

# Run doctests against the same libraries as swole test.
[private]
[positional-arguments]
doctest *crates: (fetch-builds crates)
	#!/usr/bin/env bash
	set -euo pipefail
	crates=("$@")
	if [ $# -eq 0 ]; then
		defaults=$(just default-crates)
		mapfile -t crates <<< "$defaults"
	fi
	packages=("${crates[@]/#/--package=}")
	just test-cargo test --doc "${packages[@]}" --all-features --locked

# Check every crate release-plz publishes, or just those of the crates named, against its last
# release on crates.io, by its default features and any other set its `semver_check_features` in
# .release-plz.toml lists, such as kodecs-webrtc's `session` (the rest, such as kodecs-h264's
# `internals`, carry no semver promise). A breaking change fails it unless a breaking commit (`!` or a
# `BREAKING CHANGE` footer) since that release announces one, when it only warns.
# The gate names the crates a change reaches. There, a crate whose break is already in the merge
# base only warns too, so an unrelated change can land; the Nightly names none and still fails.
# It needs crates.io, and fails without it rather than pass unchecked.
[positional-arguments]
[doc("Check public APIs against the latest crates.io releases.")]
semver *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	if ! command -v cargo-semver-checks > /dev/null; then
		exec nix develop .#release --command just semver "$@"
	fi
	# release-plz has not published these yet, so they have no baseline.
	unreleased=$(awk '/^\[\[package\]\]/ { name = "" } /^name = / { gsub(/"/, "", $3); name = $3 }
		/^release = false/ { print name }' .release-plz.toml)
	# Each line is a package and the features of one set beyond the default.
	sets=$(python -c '
	import tomllib
	with open(".release-plz.toml", "rb") as stream:
		for package in tomllib.load(stream).get("package", []):
			for features in package.get("semver_check_features", []):
				if features != ["default"]:
					print(package["name"], ",".join(features))
	')
	# Assigned apart from the loop, so a failure stops the recipe.
	metadata=$(cargo metadata --no-deps --format-version 1 --locked)
	for crate in "$@"; do
		jq -e --arg crate "$crate" 'any(.packages[]; .name == $crate)' <<< "$metadata" > /dev/null ||
			{ echo "just semver: no workspace crate is named $crate" >&2; exit 2; }
	done
	crates=$(jq -r --args '.workspace_root as $root | .packages[]
		| select(.publish != [])
		| select(($ARGS.positional | length) == 0 or (.name | IN($ARGS.positional[])))
		| "\(.name) \(.version) \(.manifest_path | rtrimstr("/Cargo.toml") | ltrimstr($root + "/"))"' \
		-- "$@" <<< "$metadata")
	names=()
	declare -A announced
	while read -r name version dir; do
		if [[ -z $name ]] || grep -qxF "$name" <<< "$unreleased"; then
			continue
		fi
		names+=("$name")
		tag=$name-v$version
		# A version published by hand, as a crate's first is, has no tag to scan from.
		if ! git rev-parse --quiet --verify "$tag^{commit}" > /dev/null; then
			echo "just semver: no tag $tag, so any breaking change in $name fails" >&2
			continue
		fi
		# A crate moved since its release has breaking commits under its old directory too.
		dirs=("$dir")
		if ! git cat-file -e "$tag:$dir/Cargo.toml" 2> /dev/null; then
			manifest=$(git grep -l "^name = \"$name\"\$" "$tag" -- '*Cargo.toml') ||
				{ echo "just semver: $tag has no manifest for $name" >&2; exit 1; }
			manifest=${manifest#"$tag:"}
			dirs+=("${manifest%/Cargo.toml}")
		fi
		if [[ -n $(git log -1 -E --format=%h --grep='^[a-z]+(\([^)]*\))?!:' --grep='^BREAKING[ -]CHANGE:' \
			"$tag..HEAD" -- "${dirs[@]}") ]]; then
			announced[$name]=1
		fi
	done <<< "$crates"
	tmp=$(mktemp -d)
	trap 'rm -rf "$tmp"' EXIT
	# Check one crate's every set despite a breaking change in one, but stop at an error.
	# cargo-semver-checks exits 100 on a breaking change, and otherwise on an error.
	check_sets() {
		local crate=$1 status=0 result name features
		shift
		cargo semver-checks check-release --default-features --package "$crate" "$@" || status=$?
		[[ $status -eq 0 || $status -eq 100 ]] || return "$status"
		while read -r name features; do
			[[ $name == "$crate" ]] || continue
			result=0
			cargo semver-checks check-release --only-explicit-features --features "$features" \
				--package "$crate" "$@" < /dev/null || result=$?
			[[ $result -eq 0 || $result -eq 100 ]] || return "$result"
			[[ $result -eq 0 ]] || status=$result
		done <<< "$sets"
		return "$status"
	}
	# Check the crates named in parallel, each apart so its status is its own, and print each
	# result whole. Leaves the crates that break in `broken`, and fails on any other error.
	check() {
		local options=() name status failed=0
		while [[ $1 != -- ]]; do options+=("$1"); shift; done
		shift
		for name in "$@"; do
			while (( $(jobs -rp | wc -l) >= ${QUEST_WORKERS:-6} )); do wait -n || true; done
			(
				status=0
				check_sets "$name" "${options[@]}" > "$tmp/$name.log" 2>&1 || status=$?
				echo "$status" > "$tmp/$name.status"
			) &
		done
		wait
		broken=()
		for name in "$@"; do
			cat "$tmp/$name.log" >&2
			status=$(< "$tmp/$name.status")
			case $status in
				0) ;;
				100) broken+=("$name") ;;
				*) echo "just semver: could not check $name (exit $status)" >&2; failed=1 ;;
			esac
		done
		return "$failed"
	}
	warn() {
		if [[ -n ${GITHUB_ACTIONS:-} ]]; then echo "::warning::just semver: $1"; else echo "just semver: warning: $1" >&2; fi
	}
	check -- "${names[@]}"
	strict=()
	for name in "${broken[@]}"; do
		if [[ -n ${announced[$name]:-} ]]; then
			warn "$name breaks its API above, as a breaking commit since its release announces"
		else
			strict+=("$name")
		fi
	done
	if [[ ${#strict[@]} -gt 0 && $# -gt 0 ]]; then
		base=$(git merge-base "${QUEST_BASE:-origin/main}" HEAD)
		mkdir "$tmp/base"
		git archive "$base" | tar -x -C "$tmp/base"
		# The Rattle crates' build scripts list their sources with Git.
		git init -q "$tmp/base"
		echo "just semver: checking ${strict[*]} against the merge base $base" >&2
		candidates=("${strict[@]}")
		check --baseline-root "$tmp/base" -- "${candidates[@]}"
		strict=("${broken[@]}")
		for name in "${candidates[@]}"; do
			[[ " ${strict[*]} " == *" $name "* ]] ||
				warn "$name breaks its API since its release, but already did at the merge base"
		done
	fi
	if [[ ${#strict[@]} -gt 0 ]]; then
		echo "just semver: unannounced breaking changes in ${strict[*]}: fix them, or announce them with a \`!\` commit" >&2
		exit 1
	fi

# Interpret the FFI crates' offline tests, and quick tests of each Rattle crate's scalar translation,
# under Miri, at once, in the flake's .#nightly shell, to catch the undefined behavior in their
# unsafe code that a native run misses: `just miri kodecs-alsa` takes just that crate. Tests that
# dlopen a library or spawn a process are `cfg_attr(miri, ignore)`. `just ci` runs a changed
# crate's, and the Nightly all of them.
[positional-arguments]
[doc("Check offline FFI tests and Rattle's Rust translations under Miri on Linux.")]
miri *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	# The crates are empty elsewhere, so the tests would pass by running none.
	[ "$(uname -s)" = Linux ] || { echo "just miri needs Linux" >&2; exit 1; }
	# rustup installs a cargo-miri that fails where the toolchain has none, so run it to tell.
	shell=()
	if ! cargo miri --version > /dev/null 2>&1; then
		shell=(nix develop .#nightly --command)
	fi
	exec "${shell[@]}" just miri-crates "$@"

[private]
[positional-arguments]
miri-crates *crates:
	#!/usr/bin/env bash
	set -euo pipefail
	if [[ $# -eq 0 ]]; then
		set -- kodecs-alsa kodecs-mediacodec kodecs-mediafoundation kodecs-pipewire kodecs-vaapi kodecs-v4l kodecs-nvenc \
			kodecs-videotoolbox kodecs-vkvideo \
			kodecs-aac kodecs-aec kodecs-flv kodecs-h264 kodecs-h265 kodecs-mp4 kodecs-mpegts \
			kodecs-opus kodecs-rbsp kodecs-rtmp kodecs-rtsp kodecs-srt kodecs-webrtc kodecs-yuv
	fi
	# Rattle proves 64-bit MIR, so its Rust runs for that width and for 32 bits. mir2rs supports only
	# little-endian 64-bit targets, wasm32, and Arm, and Miri interprets either of these on any host.
	narrow=armv7-unknown-linux-gnueabihf
	widths=(x86_64-unknown-linux-gnu "$narrow")
	targets=()
	for crate in "$@"; do
		case $crate in
			kodecs-alsa | kodecs-mediacodec) targets+=("${widths[@]}") ;;
			kodecs-aac | kodecs-aec | kodecs-flv | kodecs-h264 | kodecs-h265 | kodecs-mediafoundation | kodecs-mp4 | kodecs-mpegts | \
				kodecs-nvenc | kodecs-opus | kodecs-pipewire | kodecs-rbsp | kodecs-rtmp | kodecs-rtsp | kodecs-srt | kodecs-v4l | kodecs-vaapi | kodecs-videotoolbox | kodecs-vkvideo | kodecs-webrtc | kodecs-yuv)
				targets+=("${widths[@]}") ;;
			*) echo "just miri: $crate is not an FFI or Rattle crate it runs" >&2; exit 2 ;;
		esac
	done
	# Nix nightlies otherwise overwrite each other's miri/non-rustup while tests run.
	# Leave XDG_CACHE_HOME alone so snek and the test fixtures keep their caches.
	compiler=$(rustc -vV)
	miri_version=$(cargo miri --version)
	sysroot=$(rustc --print sysroot)
	key=$(printf '%s\n' "$compiler" "$miri_version" "$sysroot" | sha256sum | cut -d ' ' -f1)
	cache=${XDG_CACHE_HOME:-$HOME/.cache}/kodecs/miri
	mkdir -p "$cache"
	export MIRI_SYSROOT="$cache/$key"
	# Serialize only setup for this target. A sibling target may already be in use.
	setup_miri() {
		local target=$1
		[[ $target =~ ^[a-zA-Z0-9_-]+$ ]] || { echo "just miri: invalid target '$target'" >&2; exit 1; }
		flock --close "$MIRI_SYSROOT.$target.lock" bash -euo pipefail -c '
			dir="$MIRI_SYSROOT/lib/rustlib/$1"
			marker="$dir/.rustc-build-sysroot-hash"
			if [[ -d $dir && ! -f $marker ]]; then
				rm -rf -- "$dir"
			fi
			actual=$(cargo miri setup --print-sysroot --target "$1")
			if [[ $actual != "$MIRI_SYSROOT" || ! -f $marker ]]; then
				echo "just miri: setup for $1 reported $actual, expected $MIRI_SYSROOT with $marker" >&2
				exit 1
			fi
		' setup_miri "$target"
	}
	setup_miri "$(sed -n 's/^host: //p' <<< "$compiler")"
	# Crates share targets, and with none printf still ends one empty line.
	mapfile -t targets < <(printf '%s\n' "${targets[@]}" | sort -u | sed '/^$/d')
	for target in "${targets[@]}"; do setup_miri "$target"; done
	# These crates' tests decode with Rattle crates, whose NEON shifts Miri can't interpret on Arm:
	# there it takes the translation's scalar loops, as the unsafe code under test is the FFI.
	if [[ $(uname -m) == aarch64 ]]; then
		export RUSTFLAGS="${RUSTFLAGS:-} --cfg mir2rs_scalar"
	fi
	workers=${QUEST_WORKERS:-6}
	[[ $workers =~ ^[1-9][0-9]*$ ]] || { echo "just miri: QUEST_WORKERS must be a positive integer" >&2; exit 2; }
	crates=()
	statuses=$(mktemp -d)
	trap 'rm -rf "$statuses"' EXIT
	running=0
	# Start a shard once the worker cap has room. Each wrapper records its status before exiting so
	# wait -n can reap completed shards without losing the per-shard failure report.
	spawn() {
		local name=$1 index=${#crates[@]}
		shift
		while (( running >= workers )); do
			wait -n || true
			running=$((running - 1))
		done
		(
			set +e
			"$@"
			status=$?
			printf '%s\n' "$status" > "$statuses/$index"
			exit "$status"
		) &
		crates+=("$name")
		running=$((running + 1))
	}
	# Interprets a crate's tests in the background, each line naming the crate.
	miri_run() {
		local crate=$1
		shift
		cargo miri test --locked -p "$crate" "$@" 2>&1 | sed -u "s/^/[$crate] /"
	}
	miri() {
		local crate=$1
		spawn "$crate" miri_run "$@"
	}
	# Interprets a Rattle crate's tests as `miri` does, with mir2rs's portable loops in place of vector
	# intrinsics, at each width: rattle PACKAGE CARGO_ARGUMENT... -- FILTER... [--skip FILTER]...
	# Each call is a shard of about a minute at most, and every filter must match a test that passes.
	rattle() {
		local crate=$1 target
		for target in "${widths[@]}"; do
			spawn "$crate $target" rattle_run "$crate" "$target" "$@"
		done
	}
	rattle_run() {
		local crate=$1 target=$2
		shift 2
		RUSTFLAGS="--cfg mir2rs_scalar" cargo miri test --locked --target "$target" -p "$@" 2>&1 |
			awk -v name="$crate ${target%%-*}" -v arguments="$*" '
					BEGIN {
						count = split(arguments, words, " ")
						for (i = 1; i <= count && words[i] != "--"; i++) ;
						for (i++; i <= count; i++) if (words[i] == "--skip") i++; else wanted[words[i]]
					}
					{ print "[" name "] " $0; fflush() }
					/^test .* \.\.\. ok$/ { passed = 1; for (it in wanted) if (index($2, it)) delete wanted[it] }
					END {
						for (it in wanted) { print "just miri: no " name " test passed for " it; failed = 1 }
						if (!passed) { print "just miri: no " name " test passed"; failed = 1 }
						exit failed
			}'
	}
	for crate in "$@"; do
		case $crate in
			kodecs-aac)
				rattle kodecs-aac --test decode -- numbered_layouts program_pairs wrong_framing dse_fill
				# The only shard past a minute, as nothing shorter than a frame reaches SBR and stereo.
				rattle kodecs-aac --test decode -- one_he_aac_v2_frame
				rattle kodecs-aac --test encode -- one_frame the_config
				rattle kodecs-aac-harness --example parity -- quick::
				;;
			kodecs-aec)
				rattle kodecs-aec --lib -- one_resampled_frame one_voice_frame limiter_gain filters_move
				rattle kodecs-aec --lib -- one_echo_frame
				rattle kodecs-aec --lib -- one_frame_splits
				;;
			kodecs-flv) rattle kodecs-flv --lib -- tests:: --skip generated_tags ;;
			kodecs-h264)
				rattle kodecs-h264 --lib -- decode::sei decode::tables decode::macroblock decode::cabac::test::level \
					decode::transform::test::out decode::mc::tests::extend decode::mc::tests::interpolate_refuses \
					decode::deblock::test::transposes
				rattle kodecs-h264 --lib -- syntax::parser syntax::poc encode::rows::test::breaks encode::transform \
					encode::macroblock encode::kernels::test::gathers encode::cabac::test::tables \
					encode::cabac::test::rejected encode::cavlc::test::refuses decode::intra::test::rejects \
					decode::cabac::test::check syntax::write::test::exp_golomb \
					--skip matches_the_equations --skip chroma_repeats_the_edges --skip eighths_round_trip
				rattle kodecs-h264 --lib -- one_script_of_each_function
				rattle kodecs-h264 --lib -- one_cavlc_macroblock
				rattle kodecs-h264 --lib -- one_cabac_macroblock
				rattle kodecs-h264 --lib -- one_high_macroblock
				rattle kodecs-h264 --lib -- decode::decoder::test::wrapping dpb::test --skip dpb::test::model \
					--skip gaps_skip_the_middle
				rattle kodecs-h264 --test recovery -- built::swapped built::long_term_limit access_unit::units_report
				;;
			kodecs-h265)
				rattle kodecs-h265 --features decode --lib -- write::tests::headers tests::au_boundaries tests::annex_b tests::constraint \
					tests::framing tests::metadata tests::out_of_range tests::scaling_list tests::sub_layers \
					tests::synthetic tests::translation_matches_dpb tests::typed_units tests::vectors
				# These read fixtures from disk, which isolation refuses.
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-h265 --features decode --lib -- tests::dependent_segments \
					tests::parameter_sets tests::max_dpb_size tests::the_poc_tracker tests::fixtures_read
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-h265 --features decode --lib -- dpb::test
				rattle kodecs-h265 --features decode --lib -- one_block_ one_inter_unit chroma_qps filter_limits sao_classes kernels_refuse \
					twin_matches extremes_do_not
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-h265 --features decode --lib -- one_key_picture
				;;
			kodecs-mp4)
				rattle kodecs-mp4 --lib -- test:: --skip recording --skip seeded_sample
				rattle kodecs-mp4 --lib -- recording::test::recording recording::test::repair recording::test::sparse
				rattle kodecs-mp4 --test fmp4 -- --skip cmaf_packager --skip seeded_fragment --skip disjoint_runs
				rattle kodecs-mp4 --test index -- a_stale b_frames boxes_end chunks_place composition edits_delay
				rattle kodecs-mp4 --test index -- fragments_continue matches_moq offsets_past only_metadata \
					opus_counts other_tracks repeated samples_lie sync_samples unsupported
				rattle kodecs-mp4 --test index -- a_skipped_fragment
				;;
			kodecs-mpegts)
				rattle kodecs-mpegts --lib -- clock::test descriptor::test health::test mux_rate::test packet::test \
					pes::test psi::test si::test step::test timing::test \
					--skip one_packet_reads --skip pat_reports --skip picture_time --skip hevc_bounds_waiting \
					--skip the_starting_pcr --skip every_phase --skip no_longer_than --skip without_a_gap --skip from_every_pcr
				rattle kodecs-mpegts --lib -- video::test demux::test write::test \
					--skip tiny_pes --skip junk_keeps --skip reading_ahead --skip packetize_and_parse
				rattle kodecs-mpegts --lib -- schedule::test::a_unit schedule::test::a_pcr schedule::test::tables_lead \
					schedule::test::tables_that schedule::test::tables_in schedule::test::tables_begun \
					programs::test::every_pcr programs::test::a_shared_pid schedule::test::a_copy_led
				rattle kodecs-mpegts --lib -- a_rate_fits_a_sparse_track a_full_slot_keeps_video the_tables_say_how_long \
					si_follows_the_opening_without
				;;
			kodecs-opus)
				rattle kodecs-opus --lib -- one_silk_packet
				rattle kodecs-opus --lib -- comb_matches
				rattle kodecs-opus --lib -- one_celt_packet packet::test range:: decoder::test::empty silk::roots_and_logs \
					encoder::test::bitrate
				;;
			kodecs-rbsp)
				rattle kodecs-rbsp-harness --lib -- start_codes
				rattle kodecs-rbsp-harness --lib -- bits::
				rattle kodecs-rbsp-harness --lib -- engine:: units::
				;;
			kodecs-rtmp)
				rattle kodecs-rtmp --lib -- amf0::deserialization::tests amf0::serialization chunk_io::serializer \
					error::test handshake::split io::flow messages:: time::tests --skip commands_borrow
				rattle kodecs-rtmp --lib -- chunk_io::deserializer client::test::connect server::test::accepting \
					server::test::connect_and server::test::control server::test::finishing \
					server::test::a_rejection client::test::finishing io::test::one_write \
					--skip completed_ids --skip chunk_stream_limit --skip keyframes_reuse --skip input_budget
				;;
			kodecs-rtsp)
				rattle kodecs-rtsp --lib -- test::digest test::h265 test::keepalive test::malformed test::rtp_info \
					test::session test::setup test::starts test::teardown test::finish_rejects
				rattle kodecs-rtsp --test media -- --skip extends_arbitrary --skip aac_join --skip invalid_units \
					--skip reports_before
				;;
			kodecs-srt)
				rattle kodecs-srt --lib -- packet::control packet::time packet::numbers pending_connection \
					receiver::arq receiver::buffer sender::buffer \
					sender::test --skip parsed_packets --skip enforces_the_listener \
					--skip key_material --skip key_size --skip runs_match --skip reordered_fragments --skip queued_plaintext
				rattle kodecs-srt --lib --test driver -- a_connection_sends connection::engine::test::a_ \
					connection::test::joined connection::test::malformed connection::test::replies \
					listener::test::a_session listener::test::connect listener::test::reject \
					listener::test::a_connection_answers connection::test::an_unanswered connection::test::a_config \
					encryption::test::formatting engine::test::shutdown_waits
				rattle kodecs-srt --lib -- listener::test::refusals_are_forgotten
				;;
			kodecs-webrtc)
				rattle kodecs-webrtc --test roundtrip --test stun --test model -- viewers opus av1 vp9 rtx_ twcc rtcp fir \
					large_units csrc \
					aggregates one_byte attribute_rules rfc5769
				rattle kodecs-webrtc --test ice -- controlled_agent rejected_datagrams requests_hurry revoked unanswered \
					username mux_routes
				rattle kodecs-webrtc --lib --test srtp -- rfc_3711 rfc_7714 indices_run bounds_the demux_ranges never_repeats \
					seals_from_the_shared_ring fanout_error_contract sender_fast_path_never_reuses
				rattle kodecs-webrtc --test sdp -- a_minimal_answer debug_hides sections_and
				;;
			kodecs-yuv) rattle kodecs-yuv --test conversion ;;
			kodecs-alsa)
				# Exercise both C long widths through the core and the mock. Regression replay
				# reads its inputs from disk. Give the slow fault sweep its own shard.
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-alsa --lib -- every_call_can_fail
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-alsa -- --skip every_call_can_fail
				;;
			kodecs-mediafoundation)
				# Replay seeds and on-disk regressions. The synthetic sweep takes over
				# nine minutes per width under Miri and runs in the native gate.
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-mediafoundation --lib -- --skip fuzz_target_holds
				;;
			# Miri runs a binary's tests one at a time, so split them.
			kodecs-mediacodec)
				rattle kodecs-mediacodec --lib -- fuzz::test::seeded_inputs
				# The fuzz regression replay reads its inputs from disk, which isolation refuses.
				MIRIFLAGS=-Zmiri-disable-isolation \
					rattle kodecs-mediacodec --lib -- fuzz:: --skip fuzz::test::seeded_inputs
				rattle kodecs-mediacodec --lib -- state::test::a_codec state::test::a_silent
				rattle kodecs-mediacodec --lib -- state::test::a_slow
				rattle kodecs-mediacodec --lib -- --skip fuzz:: --skip state::test::a_codec \
					--skip state::test::a_silent --skip state::test::a_slow
				;;
			# The fuzz regression replay reads its inputs from disk, which isolation refuses.
			kodecs-pipewire)
				for target in "${widths[@]}"; do
					MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-pipewire --target "$target"
				done
				;;
			kodecs-vaapi)
				rattle kodecs-vaapi --lib -- oracle::
				# The mocked display opens /dev/null, which isolation refuses. Miri runs a binary's
				# tests one at a time, so split them. Intentional leaks run separately with
				# isolation and leak checks disabled, as in the NVENC shard below.
				leaky=::leaks_
				MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-vaapi -- fuzz:: --skip "$leaky"
				MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-vaapi -- encode:: --skip "$leaky"
				MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-vaapi -- decode::test::bounds:: --skip "$leaky"
				MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-vaapi -- decode:: --skip decode::test::bounds:: --skip "$leaky"
				MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-vaapi -- --skip oracle:: --skip fuzz:: --skip encode:: \
					--skip decode:: --skip "$leaky"
				miri_leaks_vaapi() {
					MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-ignore-leaks" cargo miri test --locked -p kodecs-vaapi --lib -- "$leaky" 2>&1 |
						awk '{ print "[kodecs-vaapi] " $0 } /test result: ok/ && /[1-9][0-9]* passed/ { passed=1 }
							END { if (!passed) { print "just miri: no VA-API leaks_* test passed"; exit 1 } }'
				}
				spawn "$crate" miri_leaks_vaapi
				;;
			# The mock driver opens descriptors, and the portable core also runs at both widths.
			kodecs-v4l)
				MIRIFLAGS=-Zmiri-disable-isolation miri kodecs-v4l
				rattle kodecs-v4l --lib -- rattle_core
				;;
			# The scripted driver takes descriptors of real files, which isolation refuses. ash 0.38's
			# `push_next` keeps a pointer across a mutable reborrow of what it points to, which Stacked
			# Borrows refuses in every chained call, and Tree Borrows allows.
			# Miri runs a binary's tests one at a time, so split them.
			kodecs-vkvideo)
				vkvideo() { MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-tree-borrows" miri kodecs-vkvideo "$@"; }
				vkvideo --lib -- mock::test::a_failed
				vkvideo --lib -- mock::test::a_ --skip mock::test::a_failed
				vkvideo --lib -- mock::test::every_call
				vkvideo --lib -- mock:: --skip mock::test::a_ --skip mock::test::every_call
				MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-tree-borrows" rattle kodecs-vkvideo --lib -- --skip mock::
				rattle kodecs-vkvideo --test out_of_memory --features fuzz -- portable_core_reports_every_oom zero_alloc_validation_succeeds_under_zero_budget
				;;
			# Its portable half, which holds the callback context that Apple's frameworks call through.
			# The fuzz regression replay reads its inputs from disk, which isolation refuses.
			kodecs-videotoolbox)
				# Miri runs a binary's tests one at a time, so split off the slow PPS ID sweep.
				rattle kodecs-videotoolbox --lib -- pps_id
				rattle kodecs-videotoolbox --test out_of_memory
				MIRIFLAGS=-Zmiri-disable-isolation rattle kodecs-videotoolbox --lib -- --skip pps_id
				;;
			kodecs-nvenc)
				rattle kodecs-nvenc --lib -- oracle_config oracle_status oracle_ring oracle_surfaces oracle_layout oracle_geometry bad_map_releases
				# Only tests named leaks_* intentionally keep driver-visible memory alive. Among them is
				# the fuzz regression replay, which reads its inputs from disk, as isolation refuses.
				leaky=::leaks_
				miri kodecs-nvenc -- --skip "$leaky"
				miri_leaks_nvenc() {
					MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-ignore-leaks" cargo miri test --locked -p kodecs-nvenc --lib -- "$leaky" 2>&1 |
						awk '{ print "[kodecs-nvenc] " $0 } /^test result: ok\. [1-9]/ { passed=1 }
							END { if (!passed) { print "just miri: no NVENC leaks_* test passed"; exit 1 } }'
				}
				spawn "$crate" miri_leaks_nvenc
				;;
		esac
	done
	while (( running > 0 )); do
		wait -n || true
		running=$((running - 1))
	done
	failed=0
	for i in "${!crates[@]}"; do
		status_file="$statuses/$i"
		if [[ ! -s $status_file ]] || { status=$(<"$status_file"); [[ $status != 0 ]]; }; then
			echo "just miri: ${crates[i]} failed" >&2
			failed=1
		fi
	done
	exit "$failed"

# Run before pushing. The queue passes --base at the merge base with origin/main, selecting
# changed crates and their dependents. See quest.toml's invalidate_all and shell
# lists for files that select the full gate, alongside flake.nix and flake.lock.
# Nightly runs just ci --all --no-cache --no-phases.
# Windows ignores the arguments and runs all recipes in turn.
[positional-arguments]
[doc("Run the merge queue gate for affected crates or pass --all.")]
ci *args:
	#!/usr/bin/env bash
	set -euo pipefail
	# Git Bash on Windows has no Nix for the tasks' shells, so it runs the recipes in turn.
	if command -v cygpath > /dev/null; then
		just check
		exec just test
	fi
	# Actions checkouts without an explicit scope may lack the history for a diff.
	scope=()
	if [[ -n ${GITHUB_ACTIONS:-} ]]; then
		scope=(--all)
		for arg in "$@"; do
			case "$arg" in --base|--base=*|--all) scope=(); break ;; esac
		done
	fi
	# Nightly disables Quest's phase ordering. Prove any unpublished MIR into the cache before
	# starting the concurrent full gate, so no build script looks for it too early.
	if [[ " $* " == *" --all "* ]]; then
		just rattle-check
	fi
	exec quest test --tier gate "${scope[@]}" "$@"

# Fix what the checks can fix themselves.
fix: fetch-builds
	# No --workspace, as in `just check`: kodecs-h264-reference needs the .#reference-build shell,
	# so fix its lints there by hand.
	cargo clippy --fix --allow-staged --allow-dirty --all-targets --all-features
	cargo shear --fix
	cargo sort --workspace
	cargo fmt --all
