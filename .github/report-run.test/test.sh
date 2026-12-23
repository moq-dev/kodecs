#!/usr/bin/env bash
# Runs report-run.sh against recorded API responses and a fake `gh` that keeps the issues.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)

STATE=$(mktemp)
export STATE GITHUB_REPOSITORY=moq-dev/kodecs PATH="$here:$PATH"
trap 'rm -f "$STATE" "$STATE".*' EXIT
# Issues that share only the title or only the label with Nightly's, which must stay as they are.
echo '[
	{"number": 1, "title": "Nightly is failing on main", "state": "open", "labels": [], "comments": []},
	{"number": 2, "title": "Nightly is failing on main, again", "state": "open", "labels": ["ci-failure"], "comments": []}
]' > "$STATE"
decoys=$(jq -c . "$STATE")

report() {
	"$here/../report-run.sh" "$1" > /dev/null
}
# Fail unless the jq filter holds for the issues.
expect() {
	if ! jq -e "$2" "$STATE" > /dev/null; then
		echo "report-run.sh: expected $1; the issues are:" >&2
		jq . "$STATE" >&2
		exit 1
	fi
}

report 49332679634
expect "a manual dispatch to do nothing" 'length == 2'
report 47540349043
expect "a pass with no open issue to do nothing" 'length == 2'

report 50490222576
expect "a failure to open an issue" 'length == 3 and .[2].state == "open"'
expect "it to link the run" '.[2].body | contains("actions/runs/50490222576)")'
expect "it to name the failed and cancelled jobs alone" \
	'[.[2].body | scan("- \\[(.*?)\\]")[]] == ["Windows", "Sanitizers", "RTMP and SRT interop", "Rust benchmarks"]'

report 51087196735
expect "a cancelled run to comment on the open issue" \
	'length == 3 and (.[2].comments | length == 1 and (.[0] | contains("Rust benchmarks") and contains("51087196735")))'

report 49331877664
expect "another workflow, cancelled before any job, to open its own issue" \
	'length == 4 and .[3].title == "Release is failing on main" and (.[3].body | contains("No job started"))'

report 49332679634
expect "a manual dispatch to leave the open issue alone" '.[2].comments | length == 1'

report 47540349043
expect "a pass to close its own issue alone, linking the run" \
	'.[2].state == "closed" and (.[2].comments[1] | contains("47540349043")) and .[3].state == "open"'

report 50490222576
expect "a failure after a pass to open a new issue" 'length == 5 and .[4].state == "open"'

expect "unrelated issues to stay as they were" ".[:2] == $decoys"
