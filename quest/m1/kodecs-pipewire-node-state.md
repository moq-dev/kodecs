# [XS] kodecs-pipewire callbacks never panic on daemon values

## Goal

No value the PipeWire daemon sends makes a kodecs-pipewire callback panic.
A panic there unwinds into `extern "C"` and aborts the process. This lands
before kodecs-pipewire's first publish (0.1.0), because one fix changes a
public enum. Two known cases:

- `node::NodeInfoRef::state()`, and through it `NodeInfoRef`'s `Debug` impl,
  calls `panic!("Invalid node state: {raw_state}")` on a state outside the
  ones the crate names. It runs inside the user's node `info` callback.
- A core `done` event passes the daemon's sequence number to
  `AsyncSeq::from_raw` (`kodecs-pipewire/src/core/mod.rs`), which runs
  `debug_assert!(is_async(val))` (`spa/utils/result.rs`). So in debug builds,
  a sequence number without `SPA_ASYNC_BIT` panics.

Not affected: `ObjectType::client_version` panics on `ObjectType::Other`, but
`RegistryRc::bind` returns `Error::WrongProxyType` before it gets there.

## Plan

- Add `NodeState::Unknown(i32)` carrying the raw state, and mark `NodeState`
  `#[non_exhaustive]` so later PipeWire states can get named variants without
  a breaking release. Maintainer: ✅ `Unknown(i32)` plus `#[non_exhaustive]`
  (rejected: an exhaustive enum with `Unknown(i32)`, and mapping unknown
  states to `Error`, as `StreamState::from_raw` does).
- Stop the `done` path from asserting on a daemon value. Either take the raw
  value as-is or check it fallibly; don't keep a debug-only panic.
  Maintainer: ✅ in this quest (rejected: a separate issue).
- Cover both with unit tests: a `pw_node_info` with an out-of-range state
  (`state()` and `format!("{info:?}")`), and a `done` sequence number
  without the async bit, run in a debug build.
- Note both in the crate's CHANGELOG under `## [Unreleased]`.

## Closes

- [#186](https://github.com/moq-dev/kodecs/issues/186)
