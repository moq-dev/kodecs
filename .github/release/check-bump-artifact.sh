#!/usr/bin/env bash
# Validate the file list and paths in a release-plz bump artifact.
set -euo pipefail

directory=${1:?usage: check-bump-artifact.sh ARTIFACT_DIRECTORY}
files=$directory/files.txt
patch=$directory/bump.patch
[[ -f $files && -f $patch ]] || { echo "release plan is missing files.txt or bump.patch" >&2; exit 1; }

allowed() {
    case $1 in
        Cargo.toml|Cargo.lock|kodecs-*/Cargo.toml|kodecs-*/CHANGELOG.md) return 0 ;;
        *) return 1 ;;
    esac
}

count=0
while IFS= read -r path || [[ -n $path ]]; do
    [[ -n $path && $path != /* && $path != *..* ]] || { echo "invalid release-plan path: $path" >&2; exit 1; }
    allowed "$path" || { echo "release-plan path is outside the allowlist: $path" >&2; exit 1; }
    count=$((count + 1))
done < "$files"

# Check both patch names and the declared list. A patch with no paths is valid for
# an empty plan, but the planner never uploads one with a non-empty files.txt.
while IFS= read -r path; do
    [[ -z $path ]] || { allowed "$path" || { echo "release patch path is outside the allowlist: $path" >&2; exit 1; }; }
done < <(git apply --numstat "$patch" 2>/dev/null | awk '{print $3}')
if ((count == 0)) && [[ -s $patch ]]; then
    echo "release plan has a patch but no declared files" >&2
    exit 1
fi
