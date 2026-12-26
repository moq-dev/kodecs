#!/usr/bin/env bash
# Run release-plz's unprivileged update and export only release metadata and files.
set -euo pipefail
output=${1:?usage: plan-pr.sh OUTPUT_DIRECTORY}
mkdir -p "$output"
summary=$(mktemp)
body_file=$(mktemp)
trap 'rm -f -- "$summary" "$body_file"' EXIT
release-plz update --update-deps > "$summary"

# Include a generated first changelog and make the patch an explicit index diff.
git add -A
files="$output/files.txt"
git diff --cached --name-only --no-renames | tee "$files"
while IFS= read -r path || [[ -n $path ]]; do
    case $path in
        Cargo.toml|Cargo.lock|kodecs-*/Cargo.toml|kodecs-*/CHANGELOG.md) ;;
        '') ;;
        *) echo "release-plz changed an unexpected path: $path" >&2; exit 1 ;;
    esac
done < "$files"
git diff --cached --binary --no-renames -- > "$output/bump.patch"

if [[ -s $files ]]; then
    mapfile -t updates < <(sed -nE 's/^\* `([^`]+)`: .* -> ([^ ]+).*/\1 \2/p' "$summary")
    title='chore: release'
    if ((${#updates[@]} == 1)); then
        read -r package version <<< "${updates[0]}"
        title="chore($package): release v$version"
    elif ((${#updates[@]} > 1)); then
        first_version=${updates[0]##* }
        same=true
        for update in "${updates[@]}"; do [[ ${update##* } == "$first_version" ]] || same=false; done
        [[ $same == true ]] && title="chore: release v$first_version"
    fi
    printf '## 🤖 New release\n\n' > "$body_file"
    cat "$summary" >> "$body_file"
    printf '\n\n---\nThis PR was generated with [release-plz](https://github.com/release-plz/release-plz/).' >> "$body_file"
else
    title=''
    : > "$body_file"
fi
# GitHub limits pull request bodies to 65,536 characters. jq's rawfile and
# string slice keep the JSON argument bounded while truncating on characters.
jq -n --arg title "$title" --rawfile body "$body_file" \
    '{title: $title, body: ($body[0:65536])}' > "$output/metadata.json"
.github/release/check-bump-artifact.sh "$output"
