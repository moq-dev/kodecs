# [S] Guard kodecs-pipewire Stream mutators against Node::Destroying and check SPA bounds

## Goal

Close a reentrancy hazard in `kodecs-pipewire` where `Stream::update_params`,
`Stream::set_active`, and `Stream::set_error` lack the `Node::Destroying` guard
enforced by all other stream mutators, register the roundtrip listener before
calling `sync`, and enforce `isize::try_from` bounds in SPA raw-slice helpers.

Non-goals: changing `kodecs-pipewire` public semver or rewriting the PipeWire
loop architecture.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Give `kodecs-pipewire` its own focused `m1` quest independent of the other
  Linux FFI crates (rejected: bundling into a multi-crate FFI grab-bag).

1. **Add `Node::Destroying` guard (`kodecs-pipewire/src/stream/mod.rs:411-432, 512-520`)**:
   - Check `self.node.get()` against `Node::Destroying` in `update_params`,
     `set_active`, and `set_error` (matching `connect`, `disconnect`, `flush`,
     `set_control`, and `trigger_process`) so callbacks firing synchronously
     during `pw_stream_destroy` cannot call `libpipewire` mutators on a
     destroying stream.
2. **Register listener before `sync` in `CoreRc::roundtrip` (`kodecs-pipewire/src/core/rc.rs:150-169`)**:
   - Register the `done`/`error` listener *before* invoking `self.sync(0)?` so
     synchronous error callbacks cannot be missed.
3. **Check `isize::MAX` bounds in SPA slice helpers**:
   - Validate `isize::try_from(...)` before `slice::from_raw_parts(_mut)` in
     `kodecs-pipewire/src/spa/buffer/mod.rs:107-113, 232-241, 253-267`,
     `src/spa/pod/frame.rs:30-42`, and `src/spa/utils/dict.rs:31-37`.
4. **Add regression tests and verify**:
   - Add mock/unit tests exercising `update_params`, `set_active`, and
     `set_error` during `Node::Destroying` teardown under Miri.
   - Run `nix develop --command just ci`, `just miri kodecs-pipewire`, and
     `just pipewire-1_0` / `just sanitize` on Linux.

## Hosts

- linux - run `just ci`, `just miri kodecs-pipewire`, and `just pipewire-1_0`.
