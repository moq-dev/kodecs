#!/usr/bin/env bash
set -euo pipefail

if [[ ${BENCH_REPORT_RUNNING:-} == 1 ]]; then
	echo 'bench-report: nested replay skipped' >&2
	exit 0
fi
export BENCH_REPORT_RUNNING=1
# printf reads jq's decimal points, which a decimal-comma locale rejects.
export LC_ALL=C

root=$(git rev-parse --show-toplevel)
cd "$root"
report_dir=.tmp/bench-report
provenance_file="$report_dir/provenance.json"

if [[ ${BENCH_REPORT_SKIP_RUN:-} == 1 ]]; then
	[[ -f $provenance_file ]] || { echo 'bench-report: BENCH_REPORT_SKIP_RUN=1 requires saved provenance' >&2; exit 1; }
else
	[[ $(uname -s) == Linux ]] || { echo 'bench-report: benchmark runs need Linux' >&2; exit 1; }
	# lscpu names the architecture field "Features" on ARM and "Flags" on x86. Keep /proc/cpuinfo
	# as a fallback for older Linux images, but fail instead of publishing an unidentified host.
	cpu=$(lscpu 2>/dev/null | awk -F: '/Model name|Model:/ {gsub(/^[ \t]+/, "", $2); if ($2 != "") {print $2; exit}}' || true)
	isa=$(lscpu 2>/dev/null | awk -F: '/Flags|Features/ {gsub(/^[ \t]+/, "", $2); if ($2 != "") {print $2; exit}}' || true)
	if [[ -z $cpu ]]; then cpu=$(awk -F: '/^model name|^Model/ {gsub(/^ +/, "", $2); if ($2 != "") {print $2; exit}}' /proc/cpuinfo); fi
	if [[ -z $isa ]]; then isa=$(awk -F: '/^flags|^Features/ {gsub(/^ +/, "", $2); if ($2 != "") {print $2; exit}}' /proc/cpuinfo); fi
	[[ -n $cpu && -n $isa ]] || { echo 'bench-report: could not identify CPU and ISA metadata' >&2; exit 1; }
	os=$(uname -sr)
	rust=$(rustc --version)
	nixpkgs=$(jq -r '.nodes.nixpkgs.locked.rev' flake.lock)
	inputs_sha=$(cat inputs/*.txt | sha256sum | cut -d' ' -f1)
fi

if [[ ${BENCH_REPORT_SKIP_RUN:-} == 1 ]]; then
	git_sha=$(jq -r '.commit' "$provenance_file")
	cpu=$(jq -r '.cpu' "$provenance_file")
	isa=$(jq -r '.isa' "$provenance_file")
	os=$(jq -r '.os' "$provenance_file")
	rust=$(jq -r '.rust' "$provenance_file")
	nixpkgs=$(jq -r '.nixpkgs' "$provenance_file")
	inputs_sha=$(jq -r '.inputs_sha256' "$provenance_file")
else
	dirty=$(git status --porcelain | awk '$2 != "BENCHMARKS.md"')
	[[ -z $dirty ]] || { echo 'bench-report: run from a clean tree (apart from BENCHMARKS.md)' >&2; printf '%s\n' "$dirty" >&2; exit 1; }
	# Only now, so a rejected run keeps the saved measurements.
	rm -rf "$report_dir"
	mkdir -p "$report_dir"
	git_sha=$(git rev-parse HEAD)
	jq -n --arg commit "$git_sha" --arg cpu "$cpu" --arg isa "$isa" --arg os "$os" \
		--arg rust "$rust" --arg nixpkgs "$nixpkgs" --arg inputs "$inputs_sha" \
		'{commit:$commit,cpu:$cpu,isa:$isa,os:$os,rust:$rust,nixpkgs:$nixpkgs,inputs_sha256:$inputs}' >"$provenance_file"
fi

if [[ ${BENCH_REPORT_SKIP_RUN:-} != 1 ]]; then
	just compression --json > "$report_dir/h264-compression.json"
	just compression speed "" 1,2,4,8 --json > "$report_dir/h264-speed.json"
	nix develop .#bench --command swole bench --report "$root/$report_dir/h264-bench.json" --all-details -- -p kodecs-h264-harness -p kodecs-h264-reference --bench decode
	nix develop .#bench --command swole bench --report "$root/$report_dir/h265-bench.json" --all-details -- -p kodecs-h264-reference --features h265-bench --bench h265_decode
	nix develop .#bench --command swole bench --report "$root/$report_dir/opus-bench.json" --all-details -- -p kodecs-opus-harness
	nix develop .#bench --command cargo run --release --locked -p kodecs-opus-harness --example report > "$report_dir/opus-correctness.md"
	nix develop .#bench --command scripts/bench-size.sh "$report_dir/size.json"
fi

# Prints a saved suite's rows as TSV, failing on one without any. Its callers pipe it into their loop,
# since a failure in `< <(...)` would leave an empty table.
rows() {
	jq -rn "input | if (.rows | length) == 0 then error(\"no rows\") else .rows[] end | [$2] | map(if . == null then \"n/a\" else . end) | @tsv" "$report_dir/$1"
}

format_bd_rate() {
	if [[ $1 == n/a ]]; then
		printf 'n/a'
	else
		printf '%+0.1f%%' "$1"
	fi
}

# Turn the structured compression output back into the human report without losing numeric data.
{
	cat <<'MD'
## H.264 compression

BD-rate against x264 `medium`. Stream hashes cover every encoded rung.

| mode | encoder | source | threads | PSNR | SSIM | VMAF | stream |
|---|---|---|---:|---:|---:|---:|---|
MD
	rows h264-compression.json '.mode,.codec,.source,.threads,.psnr_percent,.ssim_percent,.vmaf_percent,.stream_hash' | while IFS=$'\t' read -r mode codec source threads psnr ssim vmaf hash; do
		printf '| %s | %s | %s | %s | ' "$mode" "$codec" "$source" "$threads"
		format_bd_rate "$psnr"
		printf ' | '
		format_bd_rate "$ssim"
		printf ' | '
		format_bd_rate "$vmaf"
		printf ' | %s |\n' "$hash"
	done
} >"$report_dir/h264-compression.md"

{
	cat <<'MD'
## H.264 speed

`kodecs-h264` encode timing in each profile at four thread counts. Each stream hash covers all frames.

| encoder | source/bitrate | threads | P mean ms | P mid ms | P max ms | IDR ms | kbit/s | PSNR | stream |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
MD
	rows h264-speed.json '.codec,.source,.threads,.mean_ms,.median_ms,.max_ms,.idr_ms,.bitrate_kbit,.psnr,.stream_hash' | while IFS=$'\t' read -r codec source threads mean median max idr bitrate psnr hash; do
		printf '| %s | %s | %s | %.1f | %.1f | %.1f | %.1f | %.0f | %.2f | %s |\n' \
			"$codec" "$source" "$threads" "$mean" "$median" "$max" "$idr" "$bitrate" "$psnr" "$hash"
	done
} >"$report_dir/h264-speed.md"

# Summaries keep the committed report useful without asking readers to open ignored JSON files.
render_h264_timing() {
	cat <<'MD'
## H.264 decode timing

CPU time decodes the whole clip once: compare decoder speed by it, not by latency.

Latency runs from the call that feeds an access unit's last byte to picture output. A picture held
for later access units also waits for their decodes, so rows with delayed units measure output
delay as well as speed. `kodecs`, `ffmpeg`, and `openh264` take whole access units.
`kodecs_packets` feeds 1200-byte pieces and decodes each as it arrives, so its latency is only what
the last piece leaves to decode.

OpenH264's known 9/10 High-profile capture mismatch is recorded by `tests/clips.rs`, so its timing
is a comparison rather than a correctness claim.

| clip | decoder | CPU ms/clip | mean latency us | max latency us | max delayed units |
|---|---|---:|---:|---:|---:|
MD
	for clip in BA1_FT_C HCAFR4_HHI_A nvenc-camera-baseline-720p nvenc-camera-high-1080p; do
		for decoder in kodecs kodecs_packets ffmpeg openh264; do
			case "$decoder" in
				kodecs|kodecs_packets) crate=kodecs-h264-harness ;;
				ffmpeg|openh264) crate=kodecs-h264-reference ;;
			esac
			jq -r --arg clip "$clip" --arg decoder "$decoder" --arg crate "$crate" '
				def h($metric): .benchmarks[$crate + "/benches/decode.rs::" + $decoder + "[" + $clip + "]"].head[$metric].value;
				[($clip, $decoder, (h("user time") / 1000000), (h("latency_ns") / 1000), (h("latency_max_ns") / 1000), h("delay_units_max"))] | @tsv
			' "$report_dir/h264-bench.json" | while IFS=$'\t' read -r name impl cpu_ms mean worst delay; do
				printf '| %s | %s | %.1f | %.1f | %.1f | %.0f |\n' "$name" "$impl" "$cpu_ms" "$mean" "$worst" "$delay"
			done
		done
	done
}
render_h265_timing() {
	cat <<'MD'
## H.265 decode timing

Single-threaded whole-stream decode of ITU-T H.265.1 Main-profile conformance streams. CPU time
decodes the whole stream once, access unit by access unit.

| stream | decoder | CPU ms/stream | access units/s |
|---|---|---:|---:|
MD
	for stream in AMP_B_Samsung_7 DBLK_C_SONY_3 DELTAQP_C_SONY_3 SAO_D_Samsung_5 SDH_A_Orange_4 WPP_A_ericsson_MAIN_2; do
		for decoder in kodecs ffmpeg; do
			jq -r --arg stream "$stream" --arg decoder "$decoder" '
				def h($metric): .benchmarks["kodecs-h264-reference/benches/h265_decode.rs::" + $decoder + "[" + $stream + "]"].head[$metric].value;
				[$stream, $decoder, (h("user time") / 1000000), h("throughput")] | @tsv
			' "$report_dir/h265-bench.json" | while IFS=$'\t' read -r name impl cpu_ms throughput; do
				printf '| %s | %s | %.1f | %.1f |\n' "$name" "$impl" "$cpu_ms" "$throughput"
			done
		done
	done
}
render_opus_timing() {
	cat <<'MD'
## Opus timing

Representative 10 ms CELT decode and encode cases show scalar and SIMD `libopus 1.6.1` beside
`kodecs-opus`. Values are user CPU time per benchmark item, where one item is 1 ms of audio.

| operation | implementation | user ns/item | instructions/item |
|---|---|---:|---:|
MD
	for operation in decode encode; do
		for implementation in kodecs-opus libopus-1.6.1 libopus-1.6.1-simd; do
			key="kodecs-opus-harness/benches/opus.rs::${operation}[${implementation}/celt-10ms]"
			# celt-10ms is 3 seconds of audio in 1 ms items, hence 3000. Hosts without a PMU record
			# no instruction counts.
			jq -r --arg key "$key" '
				.benchmarks[$key].head as $h
				| [($h["user time"].value / 3000 | round),
				   ($h["instructions:u/item"].value // "N/A" | if type == "number" then round else . end)]
				| @tsv
			' "$report_dir/opus-bench.json" | \
			while IFS=$'\t' read -r user instructions; do
				printf '| %s | %s | %s | %s |\n' "$operation" "$implementation" "$user" "$instructions"
			done
		done
	done
}
render_h264_timing >"$report_dir/h264-timing.md"
render_h265_timing >"$report_dir/h265-timing.md"
render_opus_timing >"$report_dir/opus-timing.md"

rfc_total=$(awk '/^\| [0-9][0-9] \|/ {total++} END {print total + 0}' "$report_dir/opus-correctness.md")
rfc_passed=$(awk '/^\| [0-9][0-9] \|/ && $0 !~ /FAIL/ {passed++} END {print passed + 0}' "$report_dir/opus-correctness.md")
correctness=$(jq -n --argjson total "$rfc_total" --argjson passed "$rfc_passed" \
	'{rfc_8251:{passed:$passed,total:$total}}')

jq -n \
	--slurpfile provenance "$provenance_file" \
	--slurpfile compression "$report_dir/h264-compression.json" \
	--slurpfile speed "$report_dir/h264-speed.json" \
	--slurpfile h264 "$report_dir/h264-bench.json" \
	--slurpfile h265 "$report_dir/h265-bench.json" \
	--slurpfile opus "$report_dir/opus-bench.json" \
	--slurpfile size "$report_dir/size.json" \
	--argjson correctness "$correctness" \
	'{schema_version:1,provenance:$provenance[0],commands:["nix develop --command just bench-report"],compression:$compression[0],speed:$speed[0],h264_bench:$h264[0],h265_bench:$h265[0],opus_bench:$opus[0],opus_correctness:$correctness,size:$size[0]}' > .tmp/benchmarks.json

report_output=$(mktemp "$report_dir/report.XXXXXX")
trap 'rm -f "$report_output"' EXIT
{
	cat <<EOF_MD
# Benchmark report

This file is generated by \`just bench-report\`. It is an on-demand report, so timing rows describe
this host and should not be treated as a release gate. Single-thread compression rows include deterministic
stream hashes. x264's \`all\` rows use every core, so their BD-rates and hashes vary with the host
and between runs. The quality suite compares each encoder with x264 \`medium\`.
The H.264 capture comparison retains the existing note that OpenH264 differs from FFmpeg on 9 of
10 High-profile captures. The Opus correctness output reports the RFC 8251 pass count derived from
its test-vector rows, currently $rfc_passed/$rfc_total.

## Provenance

| item | value |
|---|---|
| commit | \`$git_sha\` |
| CPU | $cpu |
| ISA flags | \`$isa\` |
| OS/kernel | $os |
| Rust | \`$rust\` |
| nixpkgs | \`$nixpkgs\` |
| inputs/*.txt SHA-256 (concatenated in C locale order) | \`$inputs_sha\` |

The commit is the source that was measured. This file is committed after it, so it cannot name its
own commit. Reproduce with \`nix develop --command just bench-report\`. The machine-readable aggregate is
\`.tmp/benchmarks.json\`, which is intentionally ignored by Git.

EOF_MD
	cat "$report_dir/h264-compression.md"
	cat "$report_dir/h264-speed.md"
	cat "$report_dir/h264-timing.md"
	cat "$report_dir/h265-timing.md"
	cat "$report_dir/opus-timing.md"
	cat "$report_dir/opus-correctness.md"
	printf '\n## Benchmark files\n\nThe complete swole JSON is in `.tmp/bench-report/`.\n\n'
	printf '| suite | report |\n|---|---|\n| H.264 | `.tmp/bench-report/h264-bench.json` |\n| H.265 | `.tmp/bench-report/h265-bench.json` |\n| Opus | `.tmp/bench-report/opus-bench.json` |\n\n'
	jq -r '
		"## Stripped binary and WebAssembly sizes", "", "| artifact | bytes | delta over empty |", "|---|---:|---:|",
		(.rows[] | "| \(.name) | \(.bytes) | \(.delta_over_empty) |"), "",
		"Native probes use the Cargo release profile with symbol stripping.", "", "Shared reference libraries report the text section for comparison.", "", "| library | text bytes |", "|---|---:|",
		(.shared_libraries[] | "| \(.name) | \(.text_bytes) |"), "",
		if .schema_version == 2 then
			"WebAssembly probes target `wasm32-unknown-unknown` with `opt-level=z`, fat LTO, one codegen unit and stripped symbols.",
			"The `-simd128` rows enable SIMD. Brotli and gzip compress the `wasm-opt -Oz` output. All sizes are in bytes.", "",
			"| Wasm probe | raw | wasm-opt -Oz | Brotli -q 11 | gzip -9 |", "|---|---:|---:|---:|---:|",
			(.wasm.probes[] | "| \(.name) | \(.raw) | \(.opt) | \(.brotli) | \(.gzip) |")
		else error("unsupported size report version") end
	' "$report_dir/size.json"
} >"$report_output"
chmod 644 "$report_output"
mv "$report_output" BENCHMARKS.md
