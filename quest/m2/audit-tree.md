# [M] Audit the quest tree

## Goal

Run the `tree` audit: `quest audit tree` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Check first:

- Published versions against every quest that names one: `curl -s -A kodecs-audit https://crates.io/api/v1/crates/<crate> | jq -r .crate.max_version` for each published workspace crate (not `publish = false`).
- moq-dev/moq's open kodecs PRs (`gh pr list -R moq-dev/moq --search kodecs`): their quests sometimes track kodecs work (trusted publishers, `release.yml`), which belongs here.
- Quest text written while a PR was open ("until #N lands") goes stale when it merges; search for `until` near `#[0-9]`, `pull/`, or `lands` (`rg -inU 'until[^\n]*(\n[^\n]*)?(#[0-9]|pull/|lands)' quest`, which also matches text wrapped onto the next line) and check each PR's state.

No `Required` on m1: m1 also holds kodecs-h264's decoder, which would hold this audit for months.

## Audit

- tree

## Scheduled

- 2026-12-07 - one week after the last run
