#!/usr/bin/env bash
# Apply a validated release plan and open or refresh its PR without running Cargo.
set -euo pipefail
artifact=${1:?usage: release-pr.sh ARTIFACT_DIRECTORY}
.github/release/check-bump-artifact.sh "$artifact"
metadata=$(<"$artifact/metadata.json")
title=$(jq -er '.title | strings' <<< "$metadata")
body=$(jq -er '.body | strings' <<< "$metadata")
patch=$artifact/bump.patch
[[ -s $patch ]] || exit 0

branch=$(gh pr list --repo "$GITHUB_REPOSITORY" --state open --base main \
    --json headRefName --jq '.[] | select(.headRefName | startswith("release-plz-")) | .headRefName' | head -n 1)
if [[ -n $branch ]]; then
    git fetch origin "$branch"
    git checkout -B "$branch" "origin/$branch"
else
    branch="release-plz-$(date -u +%Y%m%d%H%M%S)"
    git checkout -B "$branch" origin/main
fi
# A three-way apply lets an existing release branch retain its earlier bump while
# taking the new plan. It still fails closed on a conflicting or unexpected edit.
git apply --index --3way "$patch"
git diff --cached --check

git config user.name 'moq-bot'
git config user.email 'moq-bot@users.noreply.github.com'
git commit -m "$title"
git push origin "HEAD:$branch"
if gh pr list --repo "$GITHUB_REPOSITORY" --state open --base main --head "$branch" --json number --jq 'length' | grep -qx 1; then
    gh pr edit --repo "$GITHUB_REPOSITORY" "$branch" --title "$title" --body "$body"
else
    gh pr create --repo "$GITHUB_REPOSITORY" --base main --head "$branch" --title "$title" --body "$body"
fi
