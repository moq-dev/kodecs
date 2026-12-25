# [L] Spike: Replace kodecs-alsa's PCM/HwParams API with typed Playback and Capture streams

## Goal

Implement as a breaking spike and evaluate while and after implementing whether replacing `kodecs-alsa`'s `PCM`/`HwParams`/`SwParams`/`Access`/`ValueOr` surface with compile-time `Playback<S>` and `Capture<S>` streams opened from a declarative `Config` eliminates per-write FFI/malloc overhead, foreign-`HwParams` traps, `PCM::drop` shadowing, and [moq-dev/kodecs#476](https://github.com/moq-dev/kodecs/issues/476) before `moq-audio` first depends on the crate.

Build the full breaking change in a draft PR (no compatibility shims), prototype `moq-audio`'s Linux ALSA backend usage against it (and test on ALSA's `null` PCM plus `just miri`), report the real before/after diff (net LOC delta, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge). If dropped, [moq-dev/kodecs#476](https://github.com/moq-dev/kodecs/issues/476) stays open for a minimal `EINVAL` fix.

Non-goals: exposing arbitrary raw `snd_pcm_hw_params_*` knobs or non-interleaved/mmap-callback paths `moq-audio` does not use.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike in `m1` now while zero crates depend on `kodecs-alsa` (`moq-dev/moq`'s [cpal-alsa-runtime](https://github.com/moq-dev/moq/blob/main/quest/parked/cpal-alsa-runtime.md) is still parked), evaluating whether the shape works cleanly before merging or dropping (rejected: dropping; waiting for `m2`).
- ✅ Replace `PCM`, `HwParams`, `SwParams`, `Access`, `Format`, and `ValueOr` outright with `Playback<S>` / `Capture<S>` (`S: Sample` sealed over `f32`, `i16`, `i32`, `u16`, `u32`, `i8`, `u8`), declarative `Config` + negotiated `Params`, recovery/poll/wait/drain helpers, and device enumeration, following [moq-dev/kodecs#449](https://github.com/moq-dev/kodecs/pull/449)'s precedent of deleting old footgun surfaces (rejected: keeping `PCM`/`HwParams`/`SwParams` as a low-level submodule and fixing `#476` separately).

Changes to build and evaluate:

1. **Typed streams (`Playback<S>` / `Capture<S>`)** (`kodecs-alsa/src/lib.rs`, `kodecs-alsa/src/pcm.rs`):
   - Seal a `Sample` trait over `f32`, `i16`, `i32`, `u16`, `u32`, `i8`, `u8` mapping each type directly to its valid `snd_pcm_format_t` (eliminating `Format::Unknown` and [moq-dev/kodecs#476](https://github.com/moq-dev/kodecs/issues/476) by construction).
   - Open streams via `Playback::<S>::open(device, &Config)` and `Capture::<S>::open(device, &Config)` where `Config` declaratively specifies `channels`, `sample_rate`, optional `period_frames` / `buffer_frames`, and `nonblock: bool` (negotiating hw_params and sw_params internally in one call and returning the negotiated `Params` on the stream, removing `HwParams`, `SwParams`, the ~30 `ValueOr` setters, and foreign-`HwParams` runtime validation).
   - Expose direct `Playback::write(&mut self, samples: &[S]) -> Result<usize>` and `Capture::read(&mut self, samples: &mut [S]) -> Result<usize>` without calling `io_checked::<S>()` (which currently runs 4 C FFI calls + `malloc`/`free` per transfer loop iteration).
   - Rename `PCM::drop` to `stop()` / `abort()` so it never shadows `std::ops::Drop`; keep `drain()`, `prepare()`, `recover(err, silent)`, `avail()`, `delay()`, `wait(timeout)`, and `poll_fds()` (keeping the early/miscounted poll guards from [moq-dev/kodecs#459](https://github.com/moq-dev/kodecs/pull/459)).
2. **Device listing & runtime loader**:
   - Keep `load()` / `unsafe load_from(path)` and `LoadError`.
   - Provide clean device enumeration covering what `moq-audio` needs (`default` device, named PCM hints / card names, direction filtering, and probing supported sample formats/rates/channel ranges for a device without exposing raw `HwParams` footguns).
3. **Verify & evaluate**:
   - Port `kodecs-alsa/tests/` (including `tests/crash.rs`, deleting only tests made unrepresentable and noting which ones in the PR), run `nix develop --command just ci` and `just miri`, and verify against ALSA's `null` PCM.
   - Check every requirement listed in `moq-dev/moq`'s [cpal-alsa-runtime](https://github.com/moq-dev/moq/blob/main/quest/parked/cpal-alsa-runtime.md) (devices, default device, input and output streams with period, sample formats, PulseAudio `default` fallback `EIO` recovery, missing-library test).
   - Report in the draft PR: net LOC delta, before/after example & test diffs, bug classes eliminated, and any friction (e.g., probing a device's supported sample formats/rates across `S` before opening), then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Hosts

- linux

## Closes

- [#476](https://github.com/moq-dev/kodecs/issues/476)
