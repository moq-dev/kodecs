# [XS] Handle unknown daemon node states in kodecs-pipewire

## Goal

`kodecs_pipewire::node::NodeInfoRef::state` (and `NodeInfoRef`'s `Debug` impl)
returns a non-panicking `NodeState` for daemon node states outside `-1..=3`
instead of panicking across `extern "C"`, landing before `kodecs-pipewire` 0.1.0
publishes so the public `NodeState` enum does not require a breaking change
later. Non-goal: changing other PipeWire object types.

## Plan

Inherited from `pipewire-rs` (imported in
[#97](https://github.com/moq-dev/kodecs/pull/97)) and flagged during review of
[#178](https://github.com/moq-dev/kodecs/pull/178).

Settled decision (2026-12-06, `/quest-import` of
[#186](https://github.com/moq-dev/kodecs/issues/186)):

- ✅ Mark `NodeState<'a>` as `#[non_exhaustive]` and add an `Unknown(i32)`
  variant (rejected: `Unknown(i32)` without `#[non_exhaustive]`; mapping unknown
  values to `NodeState::Error`). Preserves the raw daemon state code losslessly
  for callers and `Debug`, and lets future PipeWire node states be added as
  named variants without a breaking release.

Implementation notes:

- In `kodecs-pipewire/src/node.rs`, add `#[non_exhaustive]` and `Unknown(i32)`
  to `pub enum NodeState<'a>`.
- In `NodeInfoRef::state()`, replace `_ => panic!("Invalid node state: {raw_state}")`
  with `other => NodeState::Unknown(other)` (`pw_node_state` is `c_int`, which
  is `i32` on Linux).
- Add a unit test constructing a `pw_node_info` with out-of-range states (such
  as `-2` and `99`) and checking both `NodeInfoRef::state()` (returns
  `NodeState::Unknown(...)`) and `format!("{info:?}")` without panicking.

## Closes

- [#186](https://github.com/moq-dev/kodecs/issues/186)
