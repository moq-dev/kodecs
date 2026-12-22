# [S] A failed scheduled workflow opens a GitHub issue

## Goal

When a scheduled Nightly or Fuzz run, or a Release run, fails or is cancelled,
one GitHub issue per workflow opens, or gains a comment if it is already open,
naming the failed jobs and linking the run. The issue closes when that workflow
next passes. Pull requests and queue runs are unaffected.

## Plan

Nobody sees these runs fail today. From 2026-12-13 to 2026-12-19, Windows and
Sanitizers failed every scheduled Nightly. Interop failed on December 18 and 19.
The `opus_encode` fuzz target failed six of seven scheduled runs from December
15 to 20, and the benchmark job has been cancelled on every scheduled run since
December 15.

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ One GitHub issue per workflow (rejected: Discord, as moq-dev/moq's
  [Alert workflow](https://github.com/moq-dev/moq/blob/main/.github/workflows/alert.yml)
  does; both).

Add a workflow triggered by `workflow_run` on `completed`:

- Watch Nightly, Fuzz, Release, and the Nix cache workflow. Act only on runs of
  `main` whose event is `schedule`, or `push` for Release and the Nix cache.
- Grant `issues: write` and `actions: read`, nothing else. Read run metadata
  through the API only. Never check out, download, or run anything from the run.
- Find the open issue by an exact label and title so a rerun updates the same
  one. Count a cancelled or timed-out job as a failure, since that is how the
  benchmark job fails.
- Keep the script in one file that a test can run against recorded API
  responses: fail, fail again, pass, and a manual dispatch that does nothing.
- Fail `just lint` when a workflow with a `schedule` trigger is missing from the
  watch list.

Verify after landing with a dispatched copy of the workflow against a past
failed run, then with the next scheduled run.

## Related

- [Audit scheduled CI and cold builds](/quest/m2/audit-ci.md) - reads the same runs
