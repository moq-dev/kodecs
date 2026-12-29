#!/usr/bin/env bash
# A push can upload MIR and then fail packaging, or pass packaging and fail Plz.
# Only the archive job's result establishes a baseline for subsequent releases.
set -euo pipefail
actions="repos/$GITHUB_REPOSITORY/actions"
if runs=$(gh api "$actions/workflows/release.yml/runs?branch=main&event=push&per_page=100" \
	--jq '.workflow_runs[] | [.id, .head_sha] | @tsv'); then
	while read -r run_id sha; do
		[[ $run_id =~ ^[0-9]+$ && $sha =~ ^[0-9a-f]{40}$ ]] || break
		# Reruns must never use a newer push or a different history.
		[[ $sha != "$GITHUB_SHA" ]] || continue
		git merge-base --is-ancestor "$sha" HEAD || continue
		result=$(gh api "$actions/runs/$run_id/jobs?per_page=100" --paginate \
			--jq '.jobs[] | select(.name == "verify-rattle-package") | .conclusion') || break
		if [[ $result == success ]]; then
			echo "Using verified archives from run $run_id ($sha)." >&2
			echo "base=$sha"
			exit 0
		fi
	done <<< "$runs"
fi
echo "No verified baseline in recent main pushes. Checking all Rattle crates." >&2
