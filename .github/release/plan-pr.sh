#!/usr/bin/env bash
# Run release-plz's unprivileged update and export only release metadata and files.
set -euo pipefail
output=${1:?usage: plan-pr.sh OUTPUT_DIRECTORY}
mkdir -p "$output"
summary=$(mktemp)
trap 'rm -f -- "$summary"' EXIT
release-plz update --update-deps 2>&1 | tee "$summary"

files="$output/files.txt"
git diff --name-only -- | tee "$files"
while IFS= read -r path || [[ -n $path ]]; do
    case $path in
        Cargo.toml|Cargo.lock|kodecs-*/Cargo.toml|kodecs-*/CHANGELOG.md) ;;
        '') ;;
        *) echo "release-plz changed an unexpected path: $path" >&2; exit 1 ;;
    esac
done < "$files"
git diff --binary -- $(cat "$files") > "$output/bump.patch"

# release-plz's default PR template is intentionally represented in the artifact
# so the credentialed job never invokes release-plz or Cargo.
if [[ -s $files ]]; then
    title='chore: release'
    body=$(printf '## 🤖 New release\n\n%s\n\n---\nThis PR was generated with [release-plz](https://github.com/release-plz/release-plz/).' "$(cat "$summary")")
else
    title=''
    body=''
fi
jq -n --arg title "$title" --arg body "$body" '{title: $title, body: $body}' > "$output/metadata.json"
# Validate the artifact before it crosses the job boundary.
.github/release/check-bump-artifact.sh "$output"
