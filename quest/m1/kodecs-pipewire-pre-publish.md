# [S] Fix kodecs-pipewire's remaining pre-publish review findings

## Goal

Fix the 6 remaining pre-publish review findings in `kodecs-pipewire` (NULL
error-string UB, non-UTF-8 callback aborts, `spa::utils::result::Error` errno
access, dead stream callbacks, `LoadError` semver surface, and exclusive test
temp directories) before 0.1.0 publishes. Non-goal: `thread_loop` (already
deleted in [#170](https://github.com/moq-dev/kodecs/pull/170)) or the
lifetime, reentrancy, and null-node soundness holes owned by
[kodecs-pipewire-soundness](/quest/m1/kodecs-pipewire-soundness.md).

## Plan

Culprit PR: [#97](https://github.com/moq-dev/kodecs/pull/97) (final review at
`f4483c0`). Settled decisions (2026-12-06, `/quest-import` of
[#115](https://github.com/moq-dev/kodecs/issues/115)):

- `LoadError`: ✅ wrap `libloading::Error` in a crate-owned opaque `LoadError`
  (matching `kodecs-nvenc` and aligned with
  [kodecs-alsa 0.2](/quest/m1/kodecs-alsa-0.2.md)), so a `libloading` major
  bump does not break `kodecs-pipewire`'s semver surface (rejected: keeping
  `pub type LoadError = Arc<libloading::Error>`).
- Dead stream callbacks: ✅ delete the unwired `command` and `trigger_done`
  handlers from `ListenerLocalCallbacks` / `into_raw` in
  `kodecs-pipewire/src/stream/mod.rs` (rejected: adding untested builder
  setters for callbacks no consumer uses).
- `timed_wait(Duration::MAX)` panic from [#115](https://github.com/moq-dev/kodecs/issues/115):
  obsolete since [#170](https://github.com/moq-dev/kodecs/pull/170) deleted
  `thread_loop`.

Concrete items to fix and test:

1. **NULL pointer UB in C callbacks:** check `is_null()` before
   `CStr::from_ptr` in `core_events_error` (`kodecs-pipewire/src/core/mod.rs:314`)
   and `proxy_error` (`kodecs-pipewire/src/proxy.rs:334`), mapping NULL to `""`
   as `StreamState::from_raw` does. Audit other `CStr::from_ptr` calls on
   daemon-supplied pointers (`node.rs`, `core/mod.rs`, `registry/mod.rs`,
   `proxy.rs`, `stream/mod.rs`, and `spa/utils/dict.rs:141-142` where native
   protocol dicts can carry NULL `item.value` for None pods) and guard every
   nullable pointer.
2. **Non-UTF-8 aborts in `extern "C"` callbacks:** replace `.to_str().unwrap()`
   with `to_string_lossy()` or `Option<&str>` in `node.rs:204`,
   `registry/mod.rs:236`, and `core/mod.rs:383-395` so non-UTF-8 daemon strings
   cannot abort the process across FFI.
3. **`spa::utils::result::Error` errno access:** expose the raw errno (e.g.
   `raw_os_error(&self) -> i32`) and `From<Error> for std::io::Error` in
   `kodecs-pipewire/src/spa/utils/result.rs` so external callers can classify
   errors.
4. **Dead stream callbacks:** delete `command` and `trigger_done` fields and
   trampolines in `kodecs-pipewire/src/stream/mod.rs`.
5. **Opaque `LoadError`:** replace `pub type LoadError = Arc<libloading::Error>`
   in `kodecs-pipewire/src/loader.rs` with a crate-owned `Clone + Debug +
   Display + Error` wrapper.
6. **Exclusive test temp directories:** generate a unique/random directory name
   (or `tempfile`) in `kodecs-pipewire/src/tests.rs:79-86` so an aborted test
   run followed by PID reuse cannot fail `create_dir` with `EEXIST`.

## Hosts

- linux - the crate is empty elsewhere, and the tests need a PipeWire daemon

## Closes

- [#115](https://github.com/moq-dev/kodecs/issues/115)

## Related

- [Fix kodecs-pipewire's inherited soundness holes](/quest/m1/kodecs-pipewire-soundness.md) - sibling pre-publish quest
- [Ship kodecs-alsa 0.2](/quest/m1/kodecs-alsa-0.2.md) - same opaque `LoadError` convention
