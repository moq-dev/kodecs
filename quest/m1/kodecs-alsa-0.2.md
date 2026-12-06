# [S] Ship kodecs-alsa 0.2: trimmed API, fallible state readers, opaque LoadError

## Goal

Ship `kodecs-alsa` 0.2 removing duplicate `&str` constructors, `Direction`
aliases, internal `PCM::state_raw`, and the thread-unsafe `config` module,
making ALSA state and stream-enum readers fallible instead of panicking, and
wrapping `libloading::Error` behind a crate-owned `LoadError`. Non-goal: adding
new ALSA features or changing runtime `dlopen` behavior.

## Plan

Found by the bloat audit ([#155](https://github.com/moq-dev/kodecs/pull/155)).
`moq-dev/moq` does not depend on `kodecs-alsa` yet (planned in
`moq:quest/m3/cpal-alsa-runtime.md`), so shipping 0.2.0 now avoids downstream
churn before adoption.

Settled decisions (2026-12-06, `/quest-import` of
[#165](https://github.com/moq-dev/kodecs/issues/165)):

- `LoadError`: ✅ wrap `libloading::Error` in a crate-owned opaque `LoadError`
  (aligned with `kodecs-nvenc` and
  [kodecs-pipewire pre-publish](/quest/m1/kodecs-pipewire-pre-publish.md)),
  removing `libloading` from the semver surface (rejected: keeping
  `pub type LoadError = Arc<libloading::Error>`).
- `Info::get_stream`: ✅ make `Info::get_stream` (`kodecs-alsa/src/pcm.rs:57-63`)
  fallible alongside `PCM::state` and `Status::get_state` so unknown C enum
  values never panic (rejected: fixing only `PCM::state` and
  `Status::get_state`).

Concrete API changes for 0.2:

- Drop `&str` constructor duplicates of `&CStr` constructors: `PCM::new`
  (`pcm.rs:105`), `Ctl::new` (`ctl.rs:45`), and `HintIter::new_str`
  (`device_name.rs:32`).
- Drop `Direction::input()` and `Direction::output()` (`lib.rs:59-68`).
- Drop `PCM::state_raw()` (`pcm.rs:175`).
- Delete the `config` module (`lib.rs:87`, `config.rs`), removing
  `update_free_global`'s thread-safety hazard.
- Make `PCM::state` (`pcm.rs:165`), `Status::get_state` (`pcm.rs:906`), and
  `Info::get_stream` (`pcm.rs:57`) return `Result` on unknown C enum values
  instead of panicking; add unit tests for unknown raw enum ints.
- Replace `pub type LoadError = Arc<libloading::Error>` (`loader.rs:8`) with a
  crate-owned `Clone + Debug + Display + Error` wrapper.

## Hosts

- linux - `kodecs-alsa` is Linux-only (`#![cfg(target_os = "linux")]`)

## Closes

- [#165](https://github.com/moq-dev/kodecs/issues/165)

## Related

- [Fix kodecs-pipewire's remaining pre-publish review findings](/quest/m1/kodecs-pipewire-pre-publish.md) - same opaque `LoadError` convention
