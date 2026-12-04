#!/usr/bin/env bash
# Nightly's cache of `just fetch` inputs: one entry per OS, keyed on the set of input sha256s
# it holds, so it changes only when that set does.
#
#   inputs-cache.sh key [base]  print the key for inputs.txt plus base's, if base has one,
#                               and write the set to $RUNNER_TEMP/inputs.sha256
#   inputs-cache.sh prune       delete cached entries outside that set
#   inputs-cache.sh cleanup KEY delete this OS's older inputs- entries on this ref, once KEY's exists
set -euo pipefail
export LC_ALL=C

set_file=$RUNNER_TEMP/inputs.sha256

case $1 in
key)
	{
		cat inputs.txt
		if [[ -n ${2:-} ]] && git cat-file -e "$2:inputs.txt" 2> /dev/null; then
			git show "$2:inputs.txt"
		fi
	} | awk '$1 != "" && $1 !~ /^#/ { print $2 }' | sort -u > "$set_file"
	echo "inputs-v2-$RUNNER_OS-$(sha256sum < "$set_file" | cut -c1-64)"
	;;
prune)
	# The same path `just fetch` uses; on Windows it reads USERPROFILE.
	home=$HOME
	if command -v cygpath > /dev/null; then
		home=$(cygpath -u "$USERPROFILE")
	fi
	cache=${XDG_CACHE_HOME:-$home/.cache}/kodecs
	# Also drops partial downloads (.<sha256>.XXXXXX) an interrupted fetch left.
	comm -23 <(find "$cache" -mindepth 1 -maxdepth 1 -printf '%f\n' | sort) "$set_file" | while read -r name; do
		echo "pruning $name"
		rm -rf "${cache:?}/$name"
	done
	;;
cleanup)
	key=$2
	entries=$(gh cache list --repo "$GITHUB_REPOSITORY" --ref "$GITHUB_REF" --key inputs- \
		--limit 100 --json id,key,createdAt)
	created=$(jq -r --arg key "$key" '.[] | select(.key == $key) | .createdAt' <<< "$entries")
	if [[ -z $created ]]; then
		echo "No $key entry on $GITHUB_REF; leaving older entries."
		exit 0
	fi
	# Only older entries, so overlapping runs never delete each other's newer one. The API
	# trims trailing zeros from createdAt's fraction, so pad it before comparing as text.
	jq -r --arg created "$created" --arg os "$RUNNER_OS" '
		def time: capture("^(?<s>[^.Z]+)([.](?<f>[0-9]+))?Z$") | .s + ((.f // "") + "000000000")[:9];
		.[]
		| select((.key | startswith("inputs-v2-\($os)-") or startswith("inputs-\($os)-"))
			and (.createdAt | time) < ($created | time))
		| "\(.id) \(.key)"
	' <<< "$entries" | while read -r id name; do
		echo "deleting $name"
		gh cache delete --repo "$GITHUB_REPOSITORY" "$id"
	done
	;;
*)
	echo "usage: $0 key [base] | prune | cleanup KEY" >&2
	exit 1
	;;
esac
