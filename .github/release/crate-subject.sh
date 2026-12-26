#!/usr/bin/env bash
# Download and verify one published crate for an actions/attest subject.
set -euo pipefail

selection=${1:?usage: crate-subject.sh NAME@VERSION DIRECTORY COMMIT}
directory=${2:?usage: crate-subject.sh NAME@VERSION DIRECTORY COMMIT}
commit=${3:?usage: crate-subject.sh NAME@VERSION DIRECTORY COMMIT}
[[ $selection == *@* && $commit =~ ^[0-9a-f]{40}$ ]] || { echo "invalid crate subject arguments" >&2; exit 2; }
name=${selection%@*}
version=${selection#*@}
[[ $name =~ ^[A-Za-z0-9][A-Za-z0-9_-]*$ && $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.+][0-9A-Za-z.-]+)?$ ]] || {
    echo "invalid crate selection: $selection" >&2
    exit 2
}
index=${name,,}
case ${#index} in
    1|2) index="${#index}/$index" ;;
    3) index="3/${index:0:1}/$index" ;;
    *) index="${index:0:2}/${index:2:2}/$index" ;;
esac
package="$name-$version"
mkdir -p "$directory"
pending=$(mktemp "$directory/.download.XXXXXX")
trap 'rm -f -- "$pending"' EXIT
attempts=${CRATE_INDEX_ATTEMPTS:-30}
delay=${CRATE_INDEX_DELAY:-10}
expected=''
for ((attempt = 1; attempt <= attempts; attempt++)); do
    if expected=$(curl --disable --proto '=https' --fail --silent --show-error --max-time 30 \
            --retry 4 --retry-connrefused "${CRATE_INDEX_URL:-https://index.crates.io}/$index" |
        jq -ers --arg name "$name" --arg version "$version" '
            map(select(.name == $name and .vers == $version)) |
            if length == 1 then .[0].cksum | select(test("^[0-9a-f]{64}$")) else empty end'); then
        break
    fi
    expected=''
    if ((attempt < attempts)); then sleep "$delay"; fi
done
[[ -n $expected ]] || { echo "crates.io index has no checksum for $selection after $attempts attempts" >&2; exit 1; }
curl --disable --proto '=https' --fail --silent --show-error --max-time 60 \
    --retry 4 --retry-connrefused --output "$pending" \
    "${CRATE_DOWNLOAD_URL:-https://static.crates.io/crates}/$name/$package.crate"
actual=$(sha256sum < "$pending")
[[ ${actual%% *} == "$expected" ]] || { echo "crates.io archive checksum differs for $selection" >&2; exit 1; }
if ! tar -xzOf "$pending" "$package/.cargo_vcs_info.json" |
    jq -e --arg commit "$commit" '(.git.sha1 == $commit) and ((.git | has("dirty") | not) or .git.dirty == false)' >/dev/null; then
    echo "crates.io archive has missing or mismatched VCS metadata for $selection" >&2
    exit 1
fi
mv -- "$pending" "$directory/$package.crate"
