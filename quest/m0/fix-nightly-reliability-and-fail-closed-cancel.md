# [S] Fix Nightly workflow reliability and fail closed on cancelled required jobs

## Goal

Restore `Nightly` (`main` scheduled workflow) to reliably green — diagnosing
why only 3 of the last 10 runs succeeded (including `Full Linux gate` failing
in 2 of the last 5 runs and `Windows` ending in `cancelled` in run
`53160044774`, `#1003`) — and enforce a fail-closed workflow status rule so a
cancelled required Nightly job can never look green, before
[async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)
moves `miri-rattle-*` and `rattle-package` onto Nightly.

Non-goals: weakening Nightly coverage, adding blanket retries for real test
failures, or bypassing pre-publish verification in `.github/workflows/release.yml`.

## Plan

1. **Diagnose recent Nightly failures and cancellation root causes**:
   - Inspect the logs and runner events for the recent failed/cancelled Nightly
     runs (`53160044774`, `52774743321`, `52554540819`, `52348437663`),
     distinguishing external runner preemption/cancellation, timeout, shared
     target-dir races (`#1052`), and real test regressions.
   - Fix each confirmed root cause directly (no sleeps, timeouts, or loosened
     assertions).
2. **Harden `.github/workflows/nightly.yml` and `.github/workflows/report.yml`**:
   - Ensure any `cancelled` required Nightly job fails closed in the summary
     and reporting workflow rather than being treated as passing or silently
     dropped.
   - Keep any retry strictly bounded and scoped to proven runner-preemption
     infrastructure cancellations if needed, never test failures.
3. **Verification**:
   - Re-run Nightly on the current `main` SHA across the Linux and Windows
     matrices and record the verified green run URL and root-cause evidence in
     PR `## Validation`.
   - Run `nix develop --command just lint` and `quest check`.

## Hosts

- linux - run workflow checks, `just lint`, and inspect/verify Linux Nightly logs.

## Closes

- [#1003](https://github.com/moq-dev/kodecs/issues/1003)

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - depends on reliable Nightly health alongside mandatory pre-publish checks
- [isolate-doctest-target-dir-in-linux-gate](/quest/m1/isolate-doctest-target-dir-in-linux-gate.md) - fixes concurrent `doctest` vs `test` target-dir race in the Linux gate
