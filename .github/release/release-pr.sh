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

owner=${GITHUB_REPOSITORY%%/*}
[[ $owner =~ ^[A-Za-z0-9-]+$ ]] || { echo 'invalid repository owner' >&2; exit 1; }
pr=$(gh pr list --repo "$GITHUB_REPOSITORY" --state open --base main --limit 1000 \
    --json number,headRefName,headRepositoryOwner --jq \
    ".[] | select(.headRepositoryOwner.login == \"$owner\" and (.headRefName | startswith(\"release-plz-\"))) | [.number, .headRefName] | @tsv" | head -n 1)
pr_number=${pr%%$'\t'*}
branch=${pr#*$'\t'}
if [[ -n $pr_number && $pr_number == "$branch" ]]; then
    # Keep the same-repository release bot branch only.
    echo 'release PR discovery returned malformed metadata' >&2
    exit 1
fi
if [[ -n $pr_number ]]; then
    git fetch origin "$branch"
    old_tip=$(git rev-parse "origin/$branch^{commit}")
    git config user.name 'moq-bot'
    git config user.email 'moq-bot@users.noreply.github.com'
    if [[ $old_tip == "$GITHUB_SHA" ]]; then
        refresh=$GITHUB_SHA
    else
        # Build a merge commit directly. Its first parent keeps the push
        # fast-forwardable and its second parent gives the PR the planned main
        # commit as its merge base, with exactly that tree for the new patch.
        refresh=$(git commit-tree "$GITHUB_SHA^{tree}" -p "$old_tip" -p "$GITHUB_SHA" -m 'chore: refresh release branch')
    fi
    git checkout -B "$branch" "$refresh"
else
    branch="release-plz-$(date -u +%Y%m%d%H%M%S)"
    git checkout -B "$branch" "$GITHUB_SHA"
fi
# The artifact is based on GITHUB_SHA, so every refresh starts from the same main tree.
# The allowlist is checked again after applying the patch before the commit.
git apply --index "$patch"
git diff --cached --check
.github/release/check-bump-artifact.sh "$artifact" --staged

git config user.name 'moq-bot'
git config user.email 'moq-bot@users.noreply.github.com'
git commit -m "$title"
git push origin "HEAD:$branch"
if [[ -n $pr_number ]]; then
    gh pr edit --repo "$GITHUB_REPOSITORY" "$pr_number" --title "$title" --body "$body"
else
    gh pr create --repo "$GITHUB_REPOSITORY" --base main --head "$branch" --title "$title" --body "$body"
fi
