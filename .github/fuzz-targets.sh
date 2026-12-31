#!/usr/bin/env bash
# The Fuzz matrix: every target on ARM64, and those reaching x86-64 SIMD on X64 too.
# just fuzz resolves targets across crates by basename alone.
set -euo pipefail
shopt -s nullglob

# Targets whose codecs have AVX2 or SSE2 paths of their own.
x64=(
	aac_decode aac_encode aac_sbr
	access_units differential encode stream
	aec_cancel aec_limiter aec_ns_agc2 aec_resample
	h265_decode h265_decode_differential h265_kernels
	opus_decode opus_encode
	yuv_convert yuv_scale
)
# kernels compares the x86-64 SIMD kernels with their scalar twins, so it runs nowhere else.
x64_only=(kernels)

targets=()
for shim in kodecs-*/fuzz/fuzz_targets/*.rs; do
	name=${shim##*/}
	targets+=("${name%.rs}")
done

# A renamed target would otherwise lose its x86-64 job unseen. `arch` holds runner.arch's values.
jq -cn --arg x64 "${x64[*]}" --arg x64_only "${x64_only[*]}" --args '
	($x64 | split(" ")) as $x64 | ($x64_only | split(" ")) as $x64_only |
	$ARGS.positional | group_by(.) |
	if length == 0 then error("no fuzz targets found")
	elif any(length > 1) then error("duplicate fuzz targets: \(map(select(length > 1) | first))")
	else map(first) end |
	($x64 + $x64_only - .) as $missing |
	if $missing != [] then error("no such x86-64 fuzz targets: \($missing)") else . end |
	{include: (
		map({target: ., arch: "ARM64"} | select(.target | IN($x64_only[]) | not)) +
		map({target: ., arch: "X64"} | select(.target | IN(($x64 + $x64_only)[])))
	)}
' -- "${targets[@]}"
