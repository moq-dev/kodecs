# [S] Guard Format::Unknown against alsa-lib SIGABRT in kodecs-alsa

## Goal

`HwParams::set_format(Format::Unknown)` and `HwParams::test_format(Format::Unknown)` return `Err(Error::Alsa(..., libc::EINVAL))` instead of aborting the process inside `alsa-lib` (`SIGABRT`), and sibling `HwParams`/`SwParams` enum setters are verified free of sentinel-value aborts — strictly non-breaking with zero public API changes.

Non-goals: redesigning `kodecs-alsa`'s public `PCM`/`HwParams` API (the earlier `[L]` API spike was pruned in [moq-dev/kodecs#562](https://github.com/moq-dev/kodecs/pull/562) while `moq-dev/moq`'s `cpal-alsa-runtime` remains parked).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` master backlog reconciliation):

- ✅ Track [moq-dev/kodecs#476](https://github.com/moq-dev/kodecs/issues/476) as a focused non-breaking `m1` bug fix guarding `Format::Unknown` (`-1`) before FFI and auditing sibling enum setters in `kodecs-alsa/src/pcm.rs` (rejected: leaving safe-Rust `SIGABRT` unquested; reviving the dropped `[L]` ALSA API rewrite).

Root cause: `Format::Unknown` maps to `SND_PCM_FORMAT_UNKNOWN = -1` (`kodecs-alsa/src/alsa.rs:180`). Passing `-1` to `snd_pcm_hw_params_set_format` (`kodecs-alsa/src/pcm.rs:831`) or `snd_pcm_hw_params_test_format` (`kodecs-alsa/src/pcm.rs:843`) trips `assert(val <= SND_MASK_MAX)` inside `alsa-lib`'s `snd_mask_leave` (`mask_inline.h:161`), aborting safe Rust with `SIGABRT`.

Implementation:

1. **Guard `Format::Unknown` in `kodecs-alsa/src/pcm.rs:831,843`**:
   - Return `Err(Error::invalid("snd_pcm_hw_params_set_format"))` in `HwParams::set_format` and `Err(Error::invalid("snd_pcm_hw_params_test_format"))` in `HwParams::test_format` when `v == Format::Unknown`, before calling into `alsa-lib` (`Error::invalid` in `kodecs-alsa/src/error.rs:30` constructs `Error::Alsa(func, libc::EINVAL)` with a positive errno).
2. **Audit sibling `HwParams`/`SwParams` enum setters (`kodecs-alsa/src/pcm.rs`)**:
   - Check `set_access`, `test_access`, `set_tstamp_type`, and `ValueOr`-taking setters against `kodecs-alsa/src/alsa.rs` and `alsa-lib` to confirm no other enum variant carries a negative or out-of-range sentinel that triggers an `alsa-lib` assertion.
3. **Regression tests & verification**:
   - Add `hw.set_format(Format::Unknown)` and `hw.test_format(Format::Unknown)` assertions expecting `libc::EINVAL` beside the existing crash checks in `kodecs-alsa/tests/crash.rs` (on the `null` PCM, requiring no sound card).
   - Run `nix develop --command just ci` and `nix develop --command just miri kodecs-alsa` on Linux.

## Hosts

- linux - `kodecs-alsa` compiles and tests against `alsa-lib` on Linux

## Closes

- [#476](https://github.com/moq-dev/kodecs/issues/476)
