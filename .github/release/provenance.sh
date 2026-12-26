#!/usr/bin/env bash
# Emit an SLSA v1 predicate for the staged crate archives.
set -euo pipefail
directory=${1:?usage: provenance.sh SUBJECTS_DIRECTORY}
shopt -s nullglob
archives=("$directory"/*.crate)
((${#archives[@]})) || exit 0
sources=$(for archive in "${archives[@]}"; do
    name=${archive##*/}
    tar -xzOf "$archive" "${name%.crate}/.cargo_vcs_info.json" |
        jq -ec --arg name "$name" 'select(.git.sha1 | test("^[0-9a-f]{40}$")) | {key: $name, value: .git.sha1}'
done | jq -es from_entries)
digests=$(for archive in "${archives[@]}"; do
    sha=$(sha256sum < "$archive")
    jq -nc --arg name "${archive##*/}" --arg digest "${sha%% *}" '{key: $name, value: $digest}'
done | jq -es from_entries)
repo=${GITHUB_SERVER_URL:?}/$GITHUB_REPOSITORY
workflow_ref=${GITHUB_WORKFLOW_REF:?}
workflow_path=${workflow_ref#"$GITHUB_REPOSITORY"/}
workflow_path=${workflow_path%@*}
builder=${GITHUB_SERVER_URL:?}/$workflow_ref
jq -n --arg repo "$repo" --arg sha "${GITHUB_SHA:?}" --arg ref "${GITHUB_REF:?}" \
    --arg workflow "$workflow_path" --arg builder "$builder" --arg run "$GITHUB_RUN_ID" \
    --arg attempt "${GITHUB_RUN_ATTEMPT:?}" --arg event "${GITHUB_EVENT_NAME:?}" \
    --argjson sources "$sources" --argjson digests "$digests" '
    {buildDefinition: {
        buildType: "https://actions.github.io/buildtypes/workflow/v1",
        externalParameters: {workflow: {ref: $ref, repository: $repo, path: $workflow}, crateSources: $sources, crateArchives: $digests},
        internalParameters: {github: {event_name: $event}},
        resolvedDependencies: [{uri: "git+\($repo)@\($ref)", digest: {gitCommit: $sha}}]
    }, runDetails: {builder: {id: $builder}, metadata: {invocationId: "\($repo)/actions/runs/\($run)/attempts/\($attempt)"}}}'
