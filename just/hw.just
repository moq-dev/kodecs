# Stream through kodecs-v4l from the kernel's virtual camera, vivid, and through its virtual codec,
# vicodec. Load both as .github/load-vivid.sh does first; without them the tests fail.
# One thread: the tests share a vivid node, and a second stream configuring its queue gets EBUSY.
[doc("Test V4L2 with the vivid and vicodec kernel modules.")]
v4l2:
	#!/usr/bin/env bash
	set -euo pipefail
	# The crate is empty elsewhere, so the tests would pass by running none.
	[ "$(uname -s)" = Linux ] || { echo "just v4l2 needs Linux" >&2; exit 1; }
	cargo test -p kodecs-v4l --lib --locked -- --ignored --test-threads=1 vivid:: vicodec::

# Lint and test kodecs-videotoolbox on a Mac, the only host that links and runs its Apple code. The
# Nightly runs it on a hosted runner, which skips the tests that need Apple Silicon's codecs: run
# those on a Mac that has them, with `just videotoolbox --include-ignored`.
[positional-arguments]
[doc("Lint and test VideoToolbox on macOS (--include-ignored for the hardware tests).")]
videotoolbox *args:
	#!/usr/bin/env bash
	set -euo pipefail
	# The Apple code is empty elsewhere, so the tests would pass without it.
	[ "$(uname -s)" = Darwin ] || { echo "just videotoolbox needs macOS" >&2; exit 1; }
	cargo clippy -p kodecs-videotoolbox --all-targets --all-features --locked -- -D warnings
	# Only the hardware tests decode the conformance streams, so the Nightly skips their download.
	if [ $# -gt 0 ]; then just fetch inputs/h264-conformance.txt; fi
	cargo test -p kodecs-videotoolbox --all-features --locked -- "$@"

# Run kodecs-pipewire's live tests against libpipewire 1.0, whose loops call back differently, from
# the flake's .#pipewire-1_0 shell. The Nightly runs it.
[doc("Test against PipeWire 1.0.")]
pipewire-1_0:
	nix develop .#pipewire-1_0 --command cargo test -p kodecs-pipewire --lib --locked

# Run the ignored live interop tests of kodecs-rtmp, kodecs-srt and kodecs-webrtc against FFmpeg and
# libsrt's srt-live-transmit over loopback, in the `.#interop` shell that has both. One thread: each
# test runs its peers one at a time on host time. Then play from kodecs-webrtc with str0m, whose
# own workspace keeps its C dependency out of this one.
[doc("Run RTMP, SRT and WebRTC interop tests with FFmpeg, libsrt and str0m.")]
interop:
	nix develop .#interop --command cargo test -p kodecs-rtmp -p kodecs-srt -p kodecs-webrtc --features kodecs-srt/fuzz,kodecs-webrtc/session --test interop --locked -- --ignored --test-threads=1
	# Not `--locked`, as a version bump of kodecs-webrtc changes this lockfile and no gate builds it.
	nix develop .#interop --command cargo test --manifest-path kodecs-webrtc/interop/Cargo.toml --target-dir target/webrtc-interop

# Run the ignored kodecs-vkvideo tests on a GPU verified for both codecs, or the render
# node KODECS_VKVIDEO_DEVICE names, in the .#vkvideo shell with its Vulkan loader, Mesa drivers, and
# FFmpeg. The validation layer checks each call and barrier, and any message it prints fails.
[doc("Test Vulkan Video encoding and decoding on an AMD RX 9070 with Mesa RADV 26.3.2 or later.")]
vkvideo:
	#!/usr/bin/env bash
	set -euo pipefail
	[[ "$(uname -s)" == Linux ]] || { echo "just vkvideo needs Linux" >&2; exit 1; }
	log=$(mktemp)
	trap 'rm -f -- "$log"' EXIT
	VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation VK_LAYER_VALIDATE_SYNC=1 \
		nix develop .#vkvideo --command \
		cargo test -p kodecs-vkvideo --locked -- --ignored --nocapture 2>&1 | tee "$log"
	if grep -qE 'VUID-|SYNC-HAZARD' "$log"; then
		echo "just vkvideo: the validation layer objected" >&2
		exit 1
	fi

# Run the ignored kodecs-nvenc tests against the host NVIDIA driver on Linux, among them NVDEC's
# decode of every ITU H.264 stream in scope. Set KODECS_NVENC_REQUIRE_AV1=1 to fail loudly when
# the host GPU is pre-Ada instead of exercising the pre-Ada AV1 refusal path.
[doc("Test NVENC and NVDEC on NVIDIA hardware.")]
nvidia: (fetch-tests "kodecs-nvenc")
	#!/usr/bin/env bash
	set -euo pipefail
	[[ "$(uname -s)" == Linux ]] || { echo "just nvidia needs Linux" >&2; exit 1; }
	# Adding the whole host directory can shadow the dev shell's libc.
	driver_dir=$(mktemp -d)
	trap 'rm -rf -- "$driver_dir"' EXIT
	kodecs-nvenc/link-driver.sh "$driver_dir" libcuda.so.1 libnvidia-encode.so.1 libnvcuvid.so.1
	LD_LIBRARY_PATH="$driver_dir" cargo test -p kodecs-nvenc --locked -- --ignored

# Run the ignored kodecs-vaapi tests on each Intel and AMD render node in turn, with the
# .#vaapi shell's libva, drivers, and FFmpeg. Fails if no such node exists, or if any
# node lacks an encoder, decoder, or video processor the tests use. They include every H.264
# conformance stream.
[doc("Test VA-API on each Intel and AMD render node.")]
vaapi: (fetch-tests "kodecs-vaapi")
	#!/usr/bin/env bash
	set -euo pipefail
	[[ "$(uname -s)" == Linux ]] || { echo "just vaapi needs Linux" >&2; exit 1; }
	# libva picks each node's driver itself; an inherited override would force one on every node.
	unset LIBVA_DRIVER_NAME
	nodes=()
	for node in /dev/dri/renderD*; do
		vendor=/sys/class/drm/${node##*/}/device/vendor
		# A node with no PCI parent, such as vgem or an SoC GPU, has no vendor file.
		[[ -r $vendor ]] || continue
		# Intel's and AMD's PCI vendor IDs: kodecs-vaapi has no driver for another GPU.
		case $(< "$vendor") in
			0x8086 | 0x1002) nodes+=("$node") ;;
		esac
	done
	if [[ ${#nodes[@]} -eq 0 ]]; then
		echo "just vaapi: no Intel or AMD render node under /dev/dri" >&2
		exit 1
	fi
	# Every node runs, so one GPU's failure does not hide another's.
	failed=()
	for node in "${nodes[@]}"; do
		echo "just vaapi: testing $node" >&2
		KODECS_VAAPI_DEVICE=$node nix develop .#vaapi --command \
			cargo test -p kodecs-vaapi --lib --locked -- --ignored || failed+=("$node")
	done
	if [[ ${#failed[@]} -gt 0 ]]; then
		echo "just vaapi: failed on ${failed[*]}" >&2
		exit 1
	fi
