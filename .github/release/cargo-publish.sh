#!/usr/bin/env bash
# Wrap cargo publish so every successful upload is staged for attestation.
set -euo pipefail
[[ ${1:-} == publish ]] || exec "$CARGO_PUBLISH_BIN" "$@"
for arg in "$@"; do [[ $arg == --dry-run ]] && exec "$CARGO_PUBLISH_BIN" "$@"; done

args=("$@")
manifest=
name=
registry=crates-io
while (($#)); do
    case $1 in
        --manifest-path) manifest=${2:?missing manifest path}; shift ;;
        --package) name=${2:?missing package name}; shift ;;
        --registry) registry=${2:?missing registry}; shift ;;
        --registry=*) registry=${1#*=} ;;
    esac
    shift
done
[[ -n $manifest && -n $name && $registry == crates-io ]] || {
    echo "release publish requires one crates.io package and manifest" >&2
    exit 2
}
version=$("$CARGO_PUBLISH_BIN" metadata --format-version 1 --no-deps --locked --manifest-path "$manifest" |
    jq -er --arg name "$name" '.packages[] | select(.name == $name) | .version')
marker=$(mktemp "$CRATE_SUBJECTS/.missing.XXXXXX")
printf 'Pending crate attestation for %s@%s\n' "$name" "$version" > "$marker"
status=0
"$CARGO_PUBLISH_BIN" "${args[@]}" || status=$?
if ((status == 0)) && .github/release/crate-subject.sh "$name@$version" "$CRATE_SUBJECTS" "$GITHUB_SHA" >> "$marker" 2>&1; then
    rm -f -- "$marker"
fi
exit "$status"
