#!/usr/bin/env bash
# Report one finished workflow run on its workflow's issue (report.yml): a failure opens the issue,
# or comments on it if it is already open, and a pass closes it. Only scheduled runs and pushes to
# main count. It reads the run through the API alone, and runs nothing from it.
#
#   GITHUB_REPOSITORY=owner/repo report-run.sh RUN_ID
#
# report-run.test/test.sh runs it against recorded API responses.
set -euo pipefail

[[ $# -eq 1 && $1 =~ ^[0-9]+$ ]] || {
	echo "usage: $0 RUN_ID" >&2
	exit 1
}
repo=repos/$GITHUB_REPOSITORY
label=ci-failure

run=$(gh api "$repo/actions/runs/$1")
get() {
	jq -r ".$1 // empty" <<< "$run"
}
name=$(get name)
event=$(get event)
branch=$(get head_branch)
conclusion=$(get conclusion)
link="[run $(get run_number)]($(get html_url))"
echo "$name $1: $event on $branch, $conclusion"

if [[ $branch != main || ($event != schedule && $event != push) ]]; then
	echo "Not a scheduled run or a push to main; nothing to report."
	exit 0
fi

# The label and title together name the workflow's issue; only maintainers can add the label.
title="$name is failing on main"
# Listed rather than searched, as the search index lags behind new issues.
issue=$(gh api --paginate "$repo/issues?state=open&labels=$label&per_page=100" |
	jq -rs --arg title "$title" 'map(.[] | select(.title == $title)) | .[0].number // empty')

case $conclusion in
success)
	if [[ -z $issue ]]; then
		echo "Passed, with no issue open."
		exit 0
	fi
	gh api "$repo/issues/$issue/comments" -f body="$name passed: $link." --silent
	gh api -X PATCH "$repo/issues/$issue" -f state=closed -f state_reason=completed --silent
	echo "Closed #$issue."
	;;
# Every job was skipped, which says nothing either way.
skipped | neutral)
	echo "Nothing ran; nothing to report."
	;;
"")
	echo "The run is in progress again; its next completion reports it."
	;;
# failure, cancelled (as a job past its time limit ends the run), timed_out, startup_failure, ...
*)
	jobs=$(gh api --paginate "$repo/actions/runs/$1/jobs?per_page=100" | jq -r '
		.jobs[]
		| select(.conclusion | IN("success", "skipped", "neutral") | not)
		| "- [\(.name)](\(.html_url)): \(.conclusion)"')
	body="$name ended in \`$conclusion\`: $link."$'\n\n'"${jobs:-No job started.}"
	if [[ -n $issue ]]; then
		gh api "$repo/issues/$issue/comments" -f body="$body" --silent
		echo "Commented on #$issue."
	else
		gh label create "$label" --repo "$GITHUB_REPOSITORY" --force --color d73a4a \
			--description "A scheduled or publishing workflow is failing on main"
		body+=$'\n\n'"Later failures are added as comments, and this closes when $name next passes on main."
		gh api "$repo/issues" -f title="$title" -f body="$body" -f "labels[]=$label" --silent
		echo "Opened an issue."
	fi
	;;
esac
