#!/usr/bin/env bash
# Exercise the release workflow's unprivileged discovery, artifact allowlist,
# and SLSA predicate helpers with local fixtures.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT

# Unpublished-crate discovery uses Cargo metadata and the sparse index, then
# packages all missing versions in one Cargo invocation.
mkdir -p "$fixture/index/1" "$fixture/bin"
cat > "$fixture/bin/cargo" <<'SCRIPT'
#!/usr/bin/env bash
set -euo pipefail
case "$1" in
  metadata) printf '%s\n' '{"packages":[{"name":"a","version":"1.0.0","publish":null},{"name":"private","version":"1.0.0","publish":[]}]}' ;;
  package) printf '%s\n' "$*" > "$FAKE_PACKAGE_ARGS" ;;
  *) echo "fake cargo: unexpected $*" >&2; exit 1 ;;
esac
SCRIPT
chmod +x "$fixture/bin/cargo"
cat > "$fixture/bin/curl" <<'SCRIPT'
#!/usr/bin/env bash
set -euo pipefail
out= url=
while (($#)); do
  case $1 in -o) out=$2; shift ;; -*) ;; *) url=$1 ;; esac
  shift
done
cp "${url#file://}" "$out"
printf '200'
SCRIPT
chmod +x "$fixture/bin/curl"
printf '%s\n' '{"name":"a","vers":"0.9.0","cksum":"0000000000000000000000000000000000000000000000000000000000000000"}' > "$fixture/index/1/a"
FAKE_PACKAGE_ARGS="$fixture/package.args" PATH="$fixture/bin:$PATH" \
  python3 "$here/../release/verify-packages.py" --index "file://$fixture/index" >/dev/null
grep -q -- '-p a@1.0.0' "$fixture/package.args"

# Only manifests, the lockfile, and crate changelogs may cross into the
# credentialed release-pr job.
mkdir -p "$fixture/plan/kodecs-a"
printf '%s\n' Cargo.toml Cargo.lock kodecs-a/Cargo.toml kodecs-a/CHANGELOG.md > "$fixture/plan/files.txt"
: > "$fixture/plan/bump.patch"
( cd "$fixture/plan" && git init -q )
( cd "$fixture/plan" && "$here/../release/check-bump-artifact.sh" . )
printf '%s\n' .github/workflows/release.yml > "$fixture/plan/files.txt"
if ( cd "$fixture/plan" && "$here/../release/check-bump-artifact.sh" . ) 2>/dev/null; then
  echo 'allowlist accepted an unexpected path' >&2
  exit 1
fi

# Provenance must carry the archive's source commit and workflow invocation.
mkdir -p "$fixture/subjects/pkg-1.0.0"
printf '%s\n' '{"git":{"sha1":"0123456789012345678901234567890123456789","dirty":false}}' > \
  "$fixture/subjects/pkg-1.0.0/.cargo_vcs_info.json"
tar -czf "$fixture/subjects/pkg-1.0.0.crate" -C "$fixture/subjects" pkg-1.0.0
GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=moq-dev/kodecs \
GITHUB_SHA=0123456789012345678901234567890123456789 GITHUB_REF=refs/heads/main \
GITHUB_WORKFLOW_REF=moq-dev/kodecs/.github/workflows/release.yml@refs/heads/main \
GITHUB_RUN_ID=42 GITHUB_RUN_ATTEMPT=1 GITHUB_EVENT_NAME=push \
  "$here/../release/provenance.sh" "$fixture/subjects" > "$fixture/predicate.json"
jq -e '.buildDefinition.externalParameters.crateSources["pkg-1.0.0.crate"] == "0123456789012345678901234567890123456789" and .buildDefinition.externalParameters.crateArchives["pkg-1.0.0.crate"] != null and (.runDetails.metadata.invocationId | contains("/actions/runs/42/attempts/1"))' "$fixture/predicate.json" >/dev/null
