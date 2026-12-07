# [M] Audit the quest tree

## Goal

Run the `tree` audit described by `quest audit tree`.

## Plan

- Compare the workspace manifests with crates.io's `max_version` for each crate
  eligible to publish. Check `.release-plz.toml` for first-publish holds and
  check the open release PR before treating a version as published. Keep version
  numbers that identify historical decisions, baselines, or regressions.
- Check open PRs that already change quest files with `quest pr list`. Search
  moq-dev/moq's open PRs for kodecs adoption and verify the downstream quest
  paths on its default branch. Check current manifest pins for dependency waits.
- Search for time-sensitive language next to PR references, including across
  line breaks: `rg -inU 'until[^\n]*(\n[^\n]*)?(#[0-9]|pull/|lands)' quest`.
  Verify each PR's state and check the landed tree before clearing a prerequisite.
- Run on the date below. The real-time H.264 encoder spans m2, and the tree
  audit can run while that work is open.

## Audit

- tree

## Scheduled

- 2026-12-14 - one week after the last run
