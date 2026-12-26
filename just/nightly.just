# Fetch every input but the clips' raw sources (500 MB of y4m), which only
# kodecs-h264-harness/clips/encode.sh and kodecs-h264-reference's encoders read; `just fetch` gets
# them too.
[private]
fetch-decoders:
	#!/usr/bin/env bash
	set -euo pipefail
	cat inputs/{opus,h264-conformance,h264-clips}.txt | just fetch -

# Fetch what `just bench [base]` reads: the decoders' inputs, plus the baseline commit's when
# it has pinned inputs. Nightly runs it before benchmarking to save the inputs cache.
[private]
[positional-arguments]
fetch-bench base="": fetch-decoders
	#!/usr/bin/env bash
	set -euo pipefail
	if [[ -n $1 ]]; then
		bash .github/inputs-cache.sh manifest "$1" | awk '!/^source-/' | just fetch -
	fi

# Lint and test kodecs-h264-reference, which loads OpenH264 and links libavcodec, x264, and
# libvmaf, so the merge queue only compiles it and leaves its tests to this recipe and the
# nightly: it checks both decoders against the conformance streams, cross-checks them on the
# benchmark clips, replays the differential and h265_differential fuzz targets' corpora, and
# checks every reference encoder's streams on the raw sources against its reconstruction, in the
# flake's .#reference shell, which alone builds OpenH264.
[doc("Check codecs against reference implementations.")]
reference: fetch
	#!/usr/bin/env bash
	set -euo pipefail
	nix develop .#reference --command bash -euo pipefail -c '
		cargo clippy -p kodecs-h264-reference --all-targets --all-features --locked -- -D warnings
		RUSTDOCFLAGS="-D warnings" cargo doc -p kodecs-h264-reference --no-deps --all-features --locked
		cargo test -p kodecs-h264-reference --all-targets --all-features --locked
	'

# Print each encoder's BD-rate against x264 `medium`, by PSNR, SSIM, and VMAF, on every raw source,
# live at a bitrate and at fixed QPs, and every picture intra, which swole would recompute in each
# of its passes as `just bench` setup. `just compression live-qp camera` prints one mode on the
# sources whose names start with `camera`, and `just compression speed` how long kodecs-h264 takes
# a picture at live bitrates (`just compression speed camera 1,2,4,8` on each count of threads).
[positional-arguments]
[doc("Measure H.264 compression quality or encoder speed.")]
compression *args: fetch
	nix develop .#reference --command cargo run --release --locked -p kodecs-h264-reference --example compression -- "$@"

# Generate the on-demand benchmark, quality, and stripped-size report. This intentionally stays
# outside CI and Nightly because it runs the reference encoders and host-specific timing suites.
[doc("Generate the benchmark, quality and binary size report.")]
bench-report: fetch
	#!/usr/bin/env bash
	set -euo pipefail
	exec scripts/bench-report.sh

# Run the FFI crates' live tests under AddressSanitizer and LeakSanitizer, in the flake's .#nightly
# shell: kodecs-pipewire's against a private PipeWire daemon, kodecs-alsa's against libasound's
# `null` PCM, and kodecs-v4l's against the kernel's vivid camera and vicodec codec (load both as
# .github/load-vivid.sh does first; without them they fail). Only the Rust side is instrumented, so
# ASan catches the crates' own bad accesses, callbacks C makes included, and bad frees of C memory,
# but not a bad access made entirely inside the C libraries; LSan catches leaks on either side. The
# Nightly runs it.
[doc("Run live FFI tests under AddressSanitizer and LeakSanitizer.")]
sanitize:
	#!/usr/bin/env bash
	set -euo pipefail
	# The crates are empty elsewhere, so the tests would pass by running none.
	[ "$(uname -s)" = Linux ] || { echo "just sanitize needs Linux" >&2; exit 1; }
	# PipeWire unloads its plugins by default, taking the globals that still reach their
	# allocations with them, so LSan reports those allocations as leaks.
	export PIPEWIRE_DLCLOSE=false
	export LSAN_OPTIONS="suppressions=$PWD/lsan.supp:print_suppressions=0"
	sanitize() {
		# --target keeps the instrumentation off build scripts and proc-macros, and -Zbuild-std
		# instruments std too.
		nix develop .#nightly --command bash -c '
			host=$(rustc -vV | sed -n "s/^host: //p")
			rustflags=(-Zsanitizer=address)
			if [[ "$host" == aarch64-* ]]; then
				# __asan_init calls __aarch64_swp1_acq before shadow memory exists.
				# Keep Rust atomics inline so the instrumented compiler_builtins
				# does not supply that helper to the ASan runtime.
				rustflags+=(-Ctarget-feature=-outline-atomics)
			fi
			exec env RUSTFLAGS="${rustflags[*]}" RUSTDOCFLAGS="${rustflags[*]}" cargo test -Zbuild-std \
				--target "$host" --target-dir "${CARGO_TARGET_DIR:-target}/sanitize" \
				--locked "$@"' sanitize "$@"
	}
	sanitize -p kodecs-pipewire -p kodecs-alsa --lib --tests
	# One thread, as in `just v4l2`.
	sanitize -p kodecs-v4l --lib -- --ignored --test-threads=1 vivid:: vicodec::

# Check every crate release-plz publishes against its last release on crates.io, by its default
# features (the others, such as kodecs-h264's `internals`, carry no semver promise). A breaking
# change fails it unless a breaking commit (`!` or a `BREAKING CHANGE` footer) since that release
# announces one, when it only warns. The Nightly runs it.
[doc("Check public APIs against the latest crates.io releases.")]
semver:
	#!/usr/bin/env bash
	set -euo pipefail
	if ! command -v cargo-semver-checks > /dev/null; then
		exec nix develop .#release --command just semver
	fi
	# release-plz has not published these yet, so they have no baseline.
	unreleased=$(awk '/^\[\[package\]\]/ { name = "" } /^name = / { gsub(/"/, "", $3); name = $3 }
		/^release = false/ { print name }' .release-plz.toml)
	# Assigned apart from the loop, so a failure stops the recipe.
	crates=$(cargo metadata --no-deps --format-version 1 --locked | jq -r '.packages[]
		| select(.publish != [])
		| "\(.name) \(.version) \(.manifest_path | sub("/Cargo.toml$"; "") | ltrimstr("'"$PWD"'/"))"')
	strict=()
	announced=()
	while read -r name version dir; do
		if grep -qxF "$name" <<< "$unreleased"; then
			continue
		fi
		tag=$name-v$version
		# A version published by hand, as a crate's first is, has no tag to scan from.
		if ! git rev-parse --quiet --verify "$tag^{commit}" > /dev/null; then
			echo "just semver: no tag $tag, so any breaking change in $name fails" >&2
			strict+=(--package "$name")
		elif [[ -n $(git log -1 -E --format=%h --grep='^[a-z]+(\([^)]*\))?!:' --grep='^BREAKING[ -]CHANGE:' \
			"$tag..HEAD" -- "$dir") ]]; then
			announced+=(--package "$name")
		else
			strict+=(--package "$name")
		fi
	done <<< "$crates"
	check() { cargo semver-checks check-release --default-features "$@"; }
	if [[ ${#announced[@]} -gt 0 ]]; then
		# cargo-semver-checks exits 100 on a breaking change, and otherwise on an error.
		status=0
		check "${announced[@]}" || status=$?
		if [[ $status -eq 100 ]]; then
			message="just semver: breaking changes above, in crates a breaking commit since their release announces"
			[[ -n ${GITHUB_ACTIONS:-} ]] && echo "::warning::$message" || echo "$message" >&2
		elif [[ $status -ne 0 ]]; then
			exit "$status"
		fi
	fi
	if [[ ${#strict[@]} -gt 0 ]]; then
		check "${strict[@]}"
	fi

# Time the default members' bench targets with swole: `just bench` alone, `just bench <commit>`
# beside that commit's, printing each change. Pass swole's options after the commit, and
# Cargo's after `--`, such as `just bench main -- -p kodecs-rtmp`, or `-- -p kodecs-h264-reference`
# for OpenH264 and FFmpeg.
[positional-arguments]
[doc("Run benchmarks, optionally against a baseline commit.")]
bench *args:
	#!/usr/bin/env bash
	set -euo pipefail
	base=
	if [[ -n ${1:-} && $1 != -* ]]; then
		base=$(git rev-parse --verify --end-of-options "$1^{commit}")
	fi
	just fetch-bench "$base"
	if [[ -n $base ]] && ! git cat-file -e "$base:inputs/" 2>/dev/null && ! git cat-file -e "$base:inputs.txt" 2>/dev/null; then
		if git cat-file -e "$base:kodecs-opus-harness" 2>/dev/null; then
			# Before inputs.txt the baseline loaded libopus from its Nix shell.
			libraries=$(nix develop "git+file:.?rev=$base&shallow=1" --command \
				printenv KODECS_LIBOPUS_1_3_1 KODECS_LIBOPUS_1_6_1)
			mapfile -t paths <<< "$libraries"
			export KODECS_LIBOPUS_1_3_1="${paths[0]}" KODECS_LIBOPUS_1_6_1="${paths[1]}"
		fi
	fi
	exec nix develop .#bench --command swole bench "$@"

# Publish every version crates.io lacks, then open or refresh the release PR (release.yml).
release:
	#!/usr/bin/env bash
	set -euo pipefail
	test ! -e rattle/kodecs_h265/src/generated
	(
		trap 'rm -rf rattle/kodecs_h265/src/generated' EXIT
		snek rs materialize kodecs_h265
		snek rs verify-package kodecs_h265
		release-plz release --git-token "$GITHUB_TOKEN"
	)
	release-plz release-pr --git-token "$GITHUB_TOKEN"
