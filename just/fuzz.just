# Fuzz a target of any <crate>/fuzz/ by name: `just fuzz amf0 -- -max_total_time=300`.
# `just fuzz --minimize amf0` shrinks its corpus. The .#fuzz shell supplies nightly Rust
# and cargo-fuzz (install both on Windows). `just test` replays regressions on stable, and
# `just reference` those of kodecs-h264-reference's FFmpeg-backed targets.
[positional-arguments]
[doc("Fuzz a target by name or shrink its corpus with --minimize.")]
fuzz *args:
	#!/usr/bin/env bash
	set -euo pipefail
	action=run
	if [[ ${1:-} == --minimize ]]; then
		action=cmin
		shift
	fi
	target=${1:?usage: just fuzz [--minimize] TARGET [ARGS...]}
	shift

	shopt -s nullglob
	shims=(./*/fuzz/fuzz_targets/"$target".rs)
	shopt -u nullglob
	if [[ ${#shims[@]} -ne 1 ]]; then
		echo "expected one fuzz target named $target, found ${#shims[@]}: ${shims[*]}" >&2
		exit 1
	fi
	crate_root=$(dirname "$(dirname "$(dirname "${shims[0]}")")")
	crate=$(basename "$crate_root")
	dir=$crate_root/fuzz

	if [[ $crate == kodecs-opus-harness ]]; then
		just fetch-builds
	fi

	if [[ "$action" == run && -f $crate_root/examples/fuzz-seeds.rs ]]; then
		# Regenerate the seeds, so the corpus follows the code rather than a stale run.
		# On Unix, run under .#fuzz so callers like fuzz.yml need only .#just, not stable .#ci.
		if command -v cygpath > /dev/null; then
			cargo run --locked -q -p "$crate" --features fuzz --example fuzz-seeds -- "$dir"/seeds
		else
			nix develop .#fuzz --command cargo run --locked -q -p "$crate" --features fuzz --example fuzz-seeds -- "$dir"/seeds
		fi
	fi
	mkdir -p "$dir"/corpus/"$target"

	# Cargo can find an installed subcommand in CARGO_HOME/bin before searching PATH.
	fuzz_command=(nix develop .#fuzz --command cargo-fuzz)
	if command -v cygpath > /dev/null; then
		# Windows: PATH needs the POSIX form, and MSVC links libFuzzer only against Visual
		# Studio's AddressSanitizer runtime, even with `-s none`.
		sysroot=$(rustup run nightly rustc --print sysroot)
		sysroot=$(cygpath -u "$sysroot")
		# vswhere's documented fixed location; folder 42 is Program Files (x86), even under WOW64.
		vswhere="$(cygpath -F 42)/Microsoft Visual Studio/Installer/vswhere.exe"
		[[ -x $vswhere ]] || { echo "just fuzz needs Visual Studio, but $vswhere is missing" >&2; exit 1; }
		vs=$("$vswhere" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.ASAN -property installationPath)
		if [[ -z $vs ]]; then
			echo "just fuzz needs Visual Studio's C++ AddressSanitizer component (Microsoft.VisualStudio.Component.VC.ASAN)" >&2
			exit 1
		fi
		# The fuzzer loads the ASan runtime DLL, which only a Developer prompt puts on PATH.
		vs=$(cygpath -u "$vs")
		msvc=$(tr -d '[:space:]' < "$vs/VC/Auxiliary/Build/Microsoft.VCToolsVersion.default.txt")
		export PATH="$sysroot/bin:$vs/VC/Tools/MSVC/$msvc/bin/Hostx64/x64:$PATH"
		# A child finds the rustup proxy beside cargo-fuzz before searching PATH.
		export RUSTUP_TOOLCHAIN=nightly
		fuzz_command=(cargo fuzz)
	elif [[ $crate == kodecs-h264-reference ]]; then
		# Its targets load OpenH264 and bind libavcodec, from the .#reference shell.
		fuzz_command=(nix develop .#reference --command "${fuzz_command[@]}")
	fi
	# Fat LTO drops sanitizer-coverage globals ASan references; keep symbols for reports.
	export CARGO_PROFILE_RELEASE_LTO=false
	export CARGO_PROFILE_RELEASE_STRIP=none

	# On Darwin, ASan/libFuzzer default to `atos`, which can stall for minutes per new function.
	# The .#fuzz shell sets these from pkgs.llvm; also export them when llvm-symbolizer is on PATH.
	if [[ $(uname -s) == Darwin ]]; then
		if [[ -z ${ASAN_SYMBOLIZER_PATH:-} ]] && symbolizer=$(command -v llvm-symbolizer 2>/dev/null); then
			export ASAN_SYMBOLIZER_PATH=$symbolizer
			export LLVM_SYMBOLIZER_PATH=${LLVM_SYMBOLIZER_PATH:-$symbolizer}
		fi
	fi

	# These compare each of the CPU's vector sets, and only this build can force the narrower.
	if [[ $target == kernels || $target == h265_kernels ]]; then
		export RUSTFLAGS="${RUSTFLAGS:-} --cfg mir2rs_test_sets"
	fi

	# libFuzzer writes what it discovers to the first corpus directory, so the generated
	# seeds and test data after it stay read-only.
	corpora=("$dir"/corpus/"$target")
	if [[ "$action" == run && -d $dir/seeds/$target ]]; then
		corpora+=("$dir"/seeds/"$target")
	fi
	# A crate's checked-in test streams seed it too, so a cold cache starts from valid input.
	if [[ "$action" == run && -d $crate_root/tests/data ]]; then
		corpora+=("$crate_root"/tests/data)
	fi
	exec "${fuzz_command[@]}" "$action" --fuzz-dir "$dir" "$target" "${corpora[@]}" "$@"
