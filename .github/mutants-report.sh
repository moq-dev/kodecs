#!/usr/bin/env bash
# Print a Markdown table of each crate's mutants, then the missed ones, from the outcomes.json of one
# or more cargo-mutants runs, such as a crate's shards.
#
#   mutants-report.sh OUTCOMES.json...
set -euo pipefail

[[ $# -gt 0 ]] || {
	echo "usage: $0 OUTCOMES.json..." >&2
	exit 1
}

jq -rs '
	def count($summary): map(select(.summary == $summary)) | length;
	(map(select(.end_time == null)) | length) as $unfinished
	| map(.outcomes[] | select(.scenario | type == "object")
		| {summary, name: .scenario.Mutant.name, package: .scenario.Mutant.package})
	| group_by(.package) as $crates
	| "| Crate | Caught | Missed | Timeout | Unviable |",
		"| --- | ---: | ---: | ---: | ---: |",
		($crates[] | "| \(.[0].package) | \(count("CaughtMutant")) | \(count("MissedMutant")) | \(count("Timeout")) | \(count("Unviable")) |"),
		(if $unfinished > 0 then "", "\($unfinished) run(s) stopped early, so these counts are partial." else empty end),
		($crates[] | map(select(.summary == "MissedMutant") | .name) | select(length > 0)
			| . as $names | ($names[0] | split("/")[0]) as $crate
			| "", "<details><summary>\($crate): \($names | length) missed</summary>", "", "```text", $names[], "```", "", "</details>")
' "$@"
