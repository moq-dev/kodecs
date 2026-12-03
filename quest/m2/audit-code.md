# [L] Audit the code

## Goal

Run the `code` audit: `quest audit code` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Baselines and exclusions from the 2026-11-30 run:

- Out of scope: bindgen output (`kodecs-nvenc/src/sys/linux_sys/`,
  `kodecs-v4l/src/sys/`) and kodecs-opus's c2rust modules (`celt`, `silk`,
  `src`, `externs`, `varargs`), which [opus-safe](/quest/m1/opus-safe/README.md)
  replaces. kodecs-h264's derived `parser.rs`, `write.rs`, and `bits.rs` are gone;
  audit the `syntax` module that replaced them.
- Every crate now passes `clippy -D warnings` and `rustdoc -D warnings` without
  a crate-wide allow; the remaining suppressions are the bindgen and transpiled
  modules', silk's `dangerous_implicit_autorefs` (the only transpiled module
  still needing it).
  Re-check each by dropping it and re-linting.
- Check public items against moq-dev/moq's actual usage (`gh search code --repo
  moq-dev/moq kodecs_<crate>`, or the `quest/m2/kodecs/*` branches while a crate's
  switch is unmerged) before calling them dead; moq formats kodecs errors with
  `{e:?}` and rarely matches variants.
- Kept on purpose: kodecs-nvenc's `ResourceApi`, `CompletionDriver`, and
  `same_session` test seams (each has fake-driver tests), and kodecs-rtmp's
  unverified handshake packet 2 (Flash players fail the check).

## Audit

- code

## Required

- [m1](/quest/m1/README.md) - the next run follows m1's work

## Scheduled

- 2026-12-07 - one week after the last run
