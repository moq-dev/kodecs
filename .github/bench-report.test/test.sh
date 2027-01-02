#!/usr/bin/env bash
# Fixture coverage for .github/bench-report.sh. Every malformed fixture must fail.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
reader="$here/../bench-report.sh"
valid="$here/fixtures/valid.json"
MATRIX='{"include":[{"benchmarks":["faster","slower","unchanged","inconclusive","timer","mixed","short","throughput","added","removed"]}]}'
export MATRIX BENCH_BASE=base-sha
unset GITHUB_STEP_SUMMARY

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

expect_pass() {
	local name=$1 report=$2
	shift 2
	local output
	output=$("$reader" "$report")
	for expected in "$@"; do
		grep -Fqx -- "$expected" <<< "$output" || {
			echo "bench-report: $name did not contain expected line: $expected" >&2
			exit 1
		}
	done
	echo "pass $name"
}

expect_fail() {
	local name=$1 filter=$2
	local report="$tmp/$name.json"
	jq "$filter" "$valid" > "$report"
	if "$reader" "$report" > "$tmp/$name.out" 2>&1; then
		echo "bench-report: invalid fixture unexpectedly passed: $name" >&2
		cat "$tmp/$name.out" >&2
		exit 1
	fi
	echo "fail closed $name"
}

expect_pass valid "$valid" \
	'- `faster` · faster · 0.94× [0.93, 0.95]' \
	'- `slower` · slower · 1.06× [1.05, 1.07]' \
	'- `inconclusive` · inconclusive · 1.01× [0.97, 1.04]' \
	'- `timer` · unresolved · timer changed' \
	'- `mixed` · unresolved · mixed timing windows (sample → call)' \
	'- `short` · unresolved · per-call timing too close to clock resolution (clock overhead 18 ns)' \
	'- `throughput` · unresolved · throughput changed (1.1× [1.0, 1.2])'
expect_pass short-zero-overhead "$here/fixtures/short-zero-overhead.json" \
	'- `short` · unresolved · per-call timing too close to clock resolution (clock overhead 0 ns)'
expect_pass short-no-overhead "$here/fixtures/short-no-overhead.json" \
	'- `short` · unresolved · per-call timing too close to clock resolution (clock overhead unavailable)'

# The first Nightly after a wire change runs the head alone.
(
	export BENCH_BASE='' MATRIX='{"include":[{"benchmarks":["added"]}]}'
	standalone='del(.base) | .benchmarks |= {added}'
	jq "$standalone" "$valid" > "$tmp/standalone.json"
	expect_pass standalone "$tmp/standalone.json" 'Timed 1 of 1 benchmarks in 1 of 1 shards.'
	expect_fail standalone-null "$standalone | .benchmarks.added.head=null"
	expect_fail standalone-base "$standalone | .benchmarks.added.base=.benchmarks.added.head"
	expect_fail standalone-false-base "$standalone | .base=false"
)

expect_fail unknown-schema '.schema_version=5'
expect_fail wrong-mode '.mode="sim"'
expect_fail empty-benchmarks '.benchmarks={}'
expect_fail mismatched-base '.base="other-sha"'
expect_fail missing-time 'del(.benchmarks.added.head.time)'
expect_fail negative-time '.benchmarks.removed.base.time.value=-1'
expect_fail wrong-time-unit '.benchmarks.faster.head.time.unit="ms"'
expect_fail nonnumeric-time '.benchmarks.slower.base.time.value="100"'
expect_fail missing-change 'del(.benchmarks.faster.change)'
expect_fail orphan-change 'del(.benchmarks.faster.head)'
expect_fail unknown-verdict '.benchmarks.faster.change.verdict="mystery"'
expect_fail unknown-reason '.benchmarks.timer.change.reason="mystery"'
expect_fail missing-bound '.benchmarks.faster.change |= del(.value)'
expect_fail nonnumeric-bound '.benchmarks.faster.change.value="0.94"'
expect_fail inverted-bound '.benchmarks.faster.change.lower=2'
expect_fail negative-bound '.benchmarks.faster.change.lower=-1'
expect_fail timer-nonnumeric-bound '.benchmarks.timer.change.value="1"'
expect_fail timer-partial-bound '.benchmarks.timer.change.value=1'
expect_fail mixed-window '.benchmarks.mixed.windows.head.window="own"'
expect_fail short-window '.benchmarks.short.windows.head.window="sample"'
expect_fail throughput-unit '.benchmarks.throughput.change.unit="ns"'
expect_fail throughput-missing-bound 'del(.benchmarks.throughput.change.upper)'
expect_fail malformed-clock-overhead '.clock_overhead_ns="18"'
expect_fail boolean-clock-overhead '.clock_overhead_ns=false'
expect_fail negative-clock-overhead '.clock_overhead_ns=-1'

# An empty shard and a second document in another shard must not cancel out.
jq '.benchmarks |= {added}' "$valid" > "$tmp/added.json"
jq 'del(.benchmarks.added)' "$valid" > "$tmp/rest.json"
"$reader" "$tmp/rest.json" | grep -Fx 'Not timed:'
MATRIX=$(jq -nc --argjson m "$MATRIX" '{include:[{benchmarks:["added"]},{benchmarks:($m.include[0].benchmarks - ["added"])}]}')
"$reader" "$tmp/added.json" "$tmp/rest.json" | grep -Fx 'Timed 10 of 10 benchmarks in 2 of 2 shards.'
cat "$tmp/added.json" "$tmp/rest.json" > "$tmp/multiple.json"
touch "$tmp/empty.json"
if "$reader" "$tmp/multiple.json" "$tmp/empty.json" > "$tmp/multiple.out" 2>&1; then
	echo 'bench-report: malformed shard files unexpectedly passed' >&2
	exit 1
fi
echo 'fail closed malformed-shards'

# Report merging still rejects duplicate and unplanned benchmark names.
cp "$valid" "$tmp/duplicate-a.json"
if "$reader" "$valid" "$tmp/duplicate-a.json" > "$tmp/duplicate.out" 2>&1; then
	echo 'bench-report: duplicate report unexpectedly passed' >&2
	exit 1
fi
echo 'fail closed duplicate-report'
expect_fail extra-benchmark-matrix '.benchmarks.extra=.benchmarks.added'
MATRIX='{"include":[{"benchmarks":["faster"]}]}' export MATRIX
if "$reader" "$valid" > "$tmp/extra.out" 2>&1; then
	echo 'bench-report: unlisted benchmark unexpectedly passed' >&2
	exit 1
fi
echo 'fail closed unlisted-benchmark'

echo 'bench-report: all schema-v6 fixtures passed'
