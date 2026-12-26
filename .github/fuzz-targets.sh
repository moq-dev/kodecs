#!/usr/bin/env bash
# just fuzz resolves targets across crates by basename alone.
set -euo pipefail
shopt -s nullglob
targets=()
for shim in kodecs-*/fuzz/fuzz_targets/*.rs rattle/*/fuzz/fuzz_targets/*.rs; do
	name=${shim##*/}
	targets+=("${name%.rs}")
done

jq -cn --args '
	$ARGS.positional | group_by(.) |
	if length == 0 then error("no fuzz targets found")
	elif any(length > 1) then error("duplicate fuzz targets: \(map(select(length > 1) | first))")
	else {target: map(first)} end
' -- "${targets[@]}"
