#!/usr/bin/env bash
# Discover verified ancestor baselines on main for Release jobs:
# - mir_base: most recent ancestor push where "Publish proven MIR" succeeded, or
#   "Detect Rattle" succeeded and confirmed public MIR so "Publish proven MIR" was
#   skipped on a completed, uncancelled run.
# - pkg_base: most recent ancestor push where "verify-rattle-package" succeeded.
#
# Usage: release-base.sh [--job "Publish proven MIR" | --job "verify-rattle-package"]
set -euo pipefail

want_mir=1
want_pkg=1
if [[ $# -gt 0 ]]; then
	case ${1:-}:${2:-}:$# in
		--job:"Publish proven MIR":2) want_pkg=0 ;;
		--job:verify-rattle-package:2) want_mir=0 ;;
		*)
			echo 'usage: release-base.sh [--job "Publish proven MIR" | --job "verify-rattle-package"]' >&2
			exit 2
			;;
	esac
fi

mir_base=""
pkg_base=""
actions="repos/$GITHUB_REPOSITORY/actions"

if runs=$(gh api "$actions/workflows/release.yml/runs?branch=main&event=push&per_page=100" \
	--jq '.workflow_runs[] | [.id, .head_sha, (.conclusion // "in_progress")] | @tsv'); then
	while IFS=$'\t' read -r run_id sha run_conclusion; do
		[[ $run_id =~ ^[0-9]+$ && $sha =~ ^[0-9a-f]{40}$ ]] || break
		# Reruns must never use the current push, a newer push, or a different history.
		[[ $sha != "${GITHUB_SHA:-}" ]] || continue
		git merge-base --is-ancestor "$sha" HEAD 2>/dev/null || continue
		jobs=$(gh api "$actions/runs/$run_id/jobs?per_page=100" --paginate) || break
		parsed=$(jq -rs --arg run_conclusion "$run_conclusion" '
			[.[].jobs[]?] as $jobs |
			($jobs | any(.name == "Publish proven MIR" and .conclusion == "success")) as $mir_ran |
			(
				($run_conclusion == "success" or $run_conclusion == "failure") and
				($jobs | any(.conclusion == "cancelled") | not) and
				($jobs | any(.name == "Detect Rattle" and .conclusion == "success")) and
				($jobs | any(.name == "Publish proven MIR" and .conclusion == "skipped"))
			) as $mir_skipped |
			($jobs | any(.name == "verify-rattle-package" and .conclusion == "success")) as $pkg_ok |
			"\($mir_ran or $mir_skipped) \($pkg_ok)"
		' <<< "$jobs") || break
		read -r mir_ok pkg_ok <<< "$parsed"
		if [[ $want_mir -eq 1 && -z $mir_base && $mir_ok == true ]]; then
			mir_base=$sha
			echo "Using proven MIR baseline from run $run_id ($sha)." >&2
		fi
		if [[ $want_pkg -eq 1 && -z $pkg_base && $pkg_ok == true ]]; then
			pkg_base=$sha
			echo "Using verified archives baseline from run $run_id ($sha)." >&2
		fi
		if { [[ $want_mir -eq 0 ]] || [[ -n $mir_base ]]; } && \
			{ [[ $want_pkg -eq 0 ]] || [[ -n $pkg_base ]]; }; then
			break
		fi
	done <<< "$runs"
fi

if [[ $want_mir -eq 1 ]]; then
	if [[ -z $mir_base ]]; then
		echo "No verified MIR baseline in recent main pushes. Proving all Rattle crates." >&2
	fi
	echo "mir_base=$mir_base"
fi
if [[ $want_pkg -eq 1 ]]; then
	if [[ -z $pkg_base ]]; then
		echo "No verified archive baseline in recent main pushes. Checking all Rattle crates." >&2
	fi
	echo "pkg_base=$pkg_base"
fi
