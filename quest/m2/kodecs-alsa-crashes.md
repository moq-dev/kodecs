# [S] Stop two crashes in safe kodecs-alsa calls

## Goal

No safe `kodecs-alsa` call can crash the process by being made early or with the
wrong number of descriptors. It returns an error.

## Plan

Found 2026-12-22 by calling libasound the way the crate does:

- `revents` (`pcm.rs`) takes a slice of any length. ALSA plugins assert on the count,
  so an empty slice on the PipeWire plugin kills the process (`SIGABRT`). Require the
  count the PCM reports.
- `avail_update` and `revents` before `hw_params` on a PCM opened as `type rate` divide
  by zero (`SIGFPE`). Return an error while the PCM's state is `OPEN`. Check the other
  calls that read the ring for the same gap.

Add a regression test for each that runs without a sound card, on a PCM defined in the
test's own ALSA configuration, and see it crash before the fix.

Decided 2026-12-22 (maintainer, `/quest-plan`): ✅ fix only the crashes (rejected:
redesigning this API too, since nothing depends on the crate yet). The first consumer,
[moq-audio](https://github.com/moq-dev/moq/blob/main/quest/0.22.x/cpal-alsa-runtime.md),
will show what shape it needs.

## Hosts

- linux
