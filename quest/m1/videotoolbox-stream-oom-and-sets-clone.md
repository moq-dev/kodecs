# [XS] Preserve active VideoToolbox session on OOM and avoid steady-state Sets::update clones

## Goal

Fix two concrete OOM/allocation bugs introduced in `#1051` (`kodecs-videotoolbox`):
1. **`Stream::decode` drops the live hardware session on OOM
   (`kodecs-videotoolbox/src/stream.rs:44-90`)**: `let mut session =
   self.session.take();` runs before `AccessUnit::parse`, `describe`,
   `replace`, and `order.prepare()`, and the `Err(Error::OutOfMemory)` rollback
   at lines 84–89 restores `self.rasl` and `self.parameters` without restoring
   `self.session`, silently destroying an active `VTDecompressionSession` (even
   when parameter sets did not change).
2. **`Sets::update` deep-clones unconditionally on steady-state keyframes
   (`kodecs-videotoolbox/src/framing.rt:213`)**: `self.duplicate()?` clones
   VPS/SPS/PPS/SEI buffers before checking whether `newer` actually changes
   anything, causing avoidable per-keyframe heap churn and OOM failures.
3. Also bound/fallibly allocate the output callback buffer in
   `kodecs-videotoolbox/src/apple/encode.rs:319` (`vec![0; block.data_length()]`).

Non-goals: rewriting VideoToolbox to async pipelined `submit`/`receive`/`flush`
(owned by [videotoolbox-async-pipeline](/quest/m2/physics-limits/videotoolbox-async-pipeline.md),
PR `#1068` — coordinate cleanly if `#1068` lands first or folds this fix in).

## Plan

1. **Preserve `self.session` across OOM in `Stream::decode` (`src/stream.rs:44-90`)**:
   - Keep `self.session` intact (or stash `previous_session` and restore it on
     `Err(Error::OutOfMemory)`) whenever `AccessUnit::parse`, `describe`,
     `replace`, or `order.prepare()` fails with `OutOfMemory`, so an OOM
     never destroys a live session or leaves restored `self.parameters`
     sessionless.
   - Add a failing-allocator test in `kodecs-videotoolbox/tests/out_of_memory.rs`
     (and a mock-session test in `src/stream/test.rs`) that opens an active
     session first and verifies OOM on both same-parameter and replacement-
     parameter access units leaves `self.session` alive and usable.
2. **Short-circuit no-op `Sets::update` (`src/framing.rt:213`)**:
   - Check whether `newer` introduces any new/changed parameter set before
     calling `self.duplicate()?`, so repeated steady-state keyframe headers
     perform zero allocations; add an allocation-counting / failing-allocator
     regression test.
3. **Bound/fallibly allocate callback output buffer (`src/apple/encode.rs:319`)**:
   - Replace infallible `vec![0; block.data_length()]` with a bounded, fallible
     `try_reserve_exact` allocation returning a clean error on OOM or absurd
     length.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-videotoolbox/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-videotoolbox`, and
     `just rattle-package kodecs-videotoolbox`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-videotoolbox`, and `just rattle-package kodecs-videotoolbox`.

## Related

- [videotoolbox-async-pipeline](/quest/m2/physics-limits/videotoolbox-async-pipeline.md) - rewrites VideoToolbox encode/decode pipelining in `#1068`
