#!/usr/bin/env bash
# Validate a release-plz artifact and, optionally, the staged result after apply.
set -euo pipefail

directory=${1:?usage: check-bump-artifact.sh ARTIFACT_DIRECTORY [--staged]}
files=$directory/files.txt
patch=$directory/bump.patch
[[ -f $files && -f $patch ]] || { echo "release plan is missing files.txt or bump.patch" >&2; exit 1; }

allowed() {
    [[ $1 =~ ^(Cargo\.toml|Cargo\.lock|kodecs-[^/]+/(Cargo\.toml|CHANGELOG\.md))$ ]]
}
validate_file() {
    local path=$1
    [[ -n $path && $path != /* && $path != *..* ]] && allowed "$path" || {
        echo "release-plan path is outside the allowlist: $path" >&2
        return 1
    }
}

files_sorted=$(mktemp)
patch_sorted=$(mktemp)
actual_sorted=$(mktemp)
trap 'rm -f "$files_sorted" "$patch_sorted" "$actual_sorted"' EXIT

while IFS= read -r path || [[ -n $path ]]; do
    validate_file "$path"
    printf '%s\n' "$path"
done < "$files" | sort -u > "$files_sorted"

# Check every old and new path in the patch. This catches rename sources that
# git apply --numstat reports only by their destination.
patch_paths=0
while IFS= read -r line; do
    case $line in
        'diff --git a/'*' b/'*)
            old=${line#diff --git a/}; old=${old%% b/*}
            new=${line#* b/}
            validate_file "$old"; validate_file "$new"
            printf '%s\n%s\n' "$old" "$new" >> "$patch_sorted"
            patch_paths=$((patch_paths + 1)) ;;
        'rename from '*) path=${line#rename from }; validate_file "$path"; printf '%s\n' "$path" >> "$patch_sorted" ;;
        'rename to '*) path=${line#rename to }; validate_file "$path"; printf '%s\n' "$path" >> "$patch_sorted" ;;
        '--- /dev/null'*) ;;
        '--- a/'*) path=${line#--- a/}; path=${path%%$'\t'*}; validate_file "$path"; printf '%s\n' "$path" >> "$patch_sorted" ;;
        '+++ /dev/null'*) ;;
    esac
done < "$patch"
sort -u -o "$patch_sorted" "$patch_sorted"
if [[ -s $patch && $patch_paths -eq 0 ]]; then
    echo 'release plan has a patch with no recognized file paths' >&2
    exit 1
fi
if ! cmp -s "$files_sorted" "$patch_sorted"; then
    echo 'release plan file list does not match its patch paths' >&2
    diff -u "$files_sorted" "$patch_sorted" >&2 || true
    exit 1
fi

if [[ ${2:-} == --staged ]]; then
    git diff --cached --name-only --no-renames -z > "$directory/.actual-paths"
    tr '\0' '\n' < "$directory/.actual-paths" | sort -u > "$actual_sorted"
    rm -f "$directory/.actual-paths"
    while IFS= read -r path || [[ -n $path ]]; do validate_file "$path"; done < "$actual_sorted"
    if ! cmp -s "$files_sorted" "$actual_sorted"; then
        echo 'staged release PR paths do not match the validated artifact' >&2
        diff -u "$files_sorted" "$actual_sorted" >&2 || true
        exit 1
    fi
fi
