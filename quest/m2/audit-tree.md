# [M] Audit the quest tree

## Goal

Run the `tree` audit: `quest audit tree` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Check first:

- Compare the workspace manifests with crates.io's `max_version` for each crate
  eligible to publish (`curl -s -A kodecs-audit https://crates.io/api/v1/crates/<crate> | jq -r .crate.max_version`).
  Check `.release-plz.toml` for first-publish holds and check any open release
  PR before treating a version as published. Keep version numbers that identify
  historical decisions, baselines, or regressions.
- Check open PRs that already change quest files with `quest pr list`. Search
  moq-dev/moq's open PRs and quests for kodecs adoption or kodecs-owned work
  (such as trusted publishers or `release.yml`, which belongs here) and verify
  downstream quest paths on its default branch. Check current manifest pins for
  dependency waits.
- Search for time-sensitive language next to PR references, including across
  line breaks (`rg -inU 'until[^\n]*(\n[^\n]*)?(#[0-9]|pull/|lands)' quest`).
  Verify each PR's state and check the landed tree before clearing a prerequisite.

Recurs weekly in `m2` by `Scheduled` date without `Required` on `m1` (m1 holds
multi-month decoder work and the real-time H.264 encoder spans m2).

## Audit

- tree

## Scheduled

- 2026-12-17 - one week after the 2026-12-10 backlog audit
