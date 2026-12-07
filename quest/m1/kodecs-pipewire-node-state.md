# [XS] kodecs-pipewire reports unknown node states instead of panicking

## Goal

`kodecs_pipewire::node::NodeInfoRef::state()`, and through it `NodeInfoRef`'s
`Debug` impl, never panics on a node state the daemon sends outside the states
the crate names. Today it calls `panic!("Invalid node state: {raw_state}")`.
That runs inside the user's node `info` callback, so a panic there unwinds into
`extern "C"` and aborts the process. This lands before kodecs-pipewire's first
publish (0.1.0), because the fix changes a public enum.

Out of scope: auditing other daemon-controlled input. The pre-publish review
found no other reachable panic. `ObjectType::client_version` panics on
`ObjectType::Other`, but `Registry::bind` already returns
`Error::WrongProxyType` before it gets there.

## Plan

- Add `NodeState::Unknown(i32)` carrying the raw state, and mark `NodeState`
  `#[non_exhaustive]` so later PipeWire states can get named variants without
  a breaking release. Maintainer: ✅ `Unknown(i32)` plus `#[non_exhaustive]`
  (rejected: an exhaustive enum with `Unknown(i32)`, and mapping unknown
  states to `Error`, as `StreamState::from_raw` does).
- Cover it with a unit test that builds a `pw_node_info` with an out-of-range
  state and checks both `state()` and `format!("{info:?}")`.
- Note the change in the crate's CHANGELOG under `## [Unreleased]`.

## Closes

- [#186](https://github.com/moq-dev/kodecs/issues/186)
