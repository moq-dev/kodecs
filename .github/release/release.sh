#!/usr/bin/env bash
# Publish with release-plz while staging every crates.io archive for attestation.
set -euo pipefail
: "${GITHUB_TOKEN:?GITHUB_TOKEN is required}" "${CRATE_SUBJECTS:?CRATE_SUBJECTS is required}"
publish_dir=$(mktemp -d)
trap 'rm -rf -- "$publish_dir"' EXIT
export CARGO_PUBLISH_BIN
CARGO_PUBLISH_BIN=$(command -v cargo)
install -m 755 .github/release/cargo-publish.sh "$publish_dir/cargo"
mkdir -p "$CRATE_SUBJECTS"
env "CARGO=$publish_dir/cargo" "PATH=$publish_dir:$PATH" \
    release-plz release --no-verify --git-token "$GITHUB_TOKEN" --output json
