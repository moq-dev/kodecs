# [L] Audit the code

## Goal

Run the `code` audit: `quest audit code` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Baselines and exclusions from the 2026-11-30 run:

- Out of scope: bindgen output (`kodecs-nvenc/src/sys/linux_sys/`,
  `kodecs-v4l/src/sys/`). kodecs-opus's c2rust modules are gone: audit its safe
  1.6.1 port, which keeps libopus's operation order for bit-exactness. kodecs-h264's derived `parser.rs`, `write.rs`, and `bits.rs` are gone;
  audit the `syntax` module that replaced them.
- The first run removed crate-wide lint opt-outs. Check the current handwritten
  lint exceptions as well as the generated binding modules' exceptions by
  dropping them and re-linting.
- Check public items against moq-dev/moq's actual usage (`gh search code --repo
  moq-dev/moq kodecs_<crate>`). Check any open MoQ adoption PR for a crate whose
  switch has yet to land. MoQ usually formats kodecs errors with `{e:?}` and
  rarely matches variants.
- Kept on purpose: kodecs-nvenc's `ResourceApi`, `CompletionDriver`, and
  `same_session` test seams (each has fake-driver tests), and kodecs-rtmp's
  unverified handshake packet 2 (Flash players fail the check).

## Audit

- code

## Required

- [m1](/quest/m1/README.md) - the next run follows m1's work

## Scheduled

- 2026-12-07 - one week after the last run
