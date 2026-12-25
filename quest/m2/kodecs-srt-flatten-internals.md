# [L] Flatten kodecs-srt internal layers and consolidate remaining overlapping test suites

## Goal

After `m1`'s SRT sender redesign and O(1) receive ring settle the internals, flatten `kodecs-srt`'s redundant internal wrapper layers (`Connection`→`Engine` indirection and the `options/` vs `settings/` module split) and consolidate remaining overlapping `src/tests/` simulator/session and unit-test permutations superseded by its 6 `klaw` models, fuzz targets, and `libsrt` interop suite — cutting ~5–6k LoC with zero public API or wire changes and no loss of invariant coverage.

Non-goals: changing `kodecs-srt`'s public API or wire format, deleting `klaw` models or `libsrt` interop, or duplicating the legacy unit-test pruning already scoped in [moq-dev/kodecs#553](https://github.com/moq-dev/kodecs/pull/553) (`kodecs-srt-prune-tests.md` and `kodecs-srt-sender-redesign.md`).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit):

- ✅ Flatten internal `Connection`/`Engine`/`options`/`settings` layering and consolidate remaining overlapping SRT test/simulator suites after `m1`'s sender redesign and zero-copy receive ring land (rejected: pruning tests only while leaving internal indirection; dropping SRT cleanup).

Work:

1. **Flatten internal module layering**:
   - Audit and fold redundant pass-through layers between `src/connection/mod.rs` (541 LoC) and `src/connection/engine/mod.rs` (631 LoC) after `kodecs-srt-sender-redesign` removes `Output`'s media queue.
   - Merge the fragmented `src/options/` (391 LoC across 6 tiny files) and `src/settings/` (144 LoC across 3 files) modules into one cohesive internal config/settings module, and collapse single-caller `srt-protocol` remnants (such as unused `RejectReason` conversion boilerplate and legacy HSv4 stubs in `src/packet/control/mod.rs` that only reject non-HSv5 peers).
2. **Consolidate remaining overlapping tests (post-`#553`)**:
   - Building on [moq-dev/kodecs#553](https://github.com/moq-dev/kodecs/pull/553)'s initial legacy test pruning, collapse remaining repetitive scenario permutations across `src/tests/` (2,363 LoC: `session.rs`, `stateful.rs`, `connect.rs`, `simulator.rs`) and `src/**/test.rs` into parameterized tables where `src/**/model.rs` (`klaw`), `src/fuzz.rs`, and `tests/interop.rs` already prove the exact invariant.
   - Preserve every distinct protocol edge case and regression test; report before/after prod LoC, test LoC, LLVM line coverage, and `just test kodecs-srt` runtime in the PR.
3. **Verify**:
   - Run `nix develop --command just ci` and `nix develop --command just interop` (verifying against `libsrt` over loopback with loss and encryption).

## Required

- [Demand-driven kodecs-srt sender with bounded bursts and vanished-peer check](/quest/m1/kodecs-srt-sender-redesign.md) - settles `Output` and sender buffer internals before flattening
- [Replace kodecs-srt receive VecDeque with an O(1) ring and fuse TX encryption](/quest/m1/kodecs-srt-zero-copy-ring.md) - settles `ReceiveBuffer` and encryption internals before flattening

## Related

- [moq-dev/kodecs#553](https://github.com/moq-dev/kodecs/pull/553) - prunes ~69 legacy `srt-rs` unit tests first (avoid duplicating its deletions)
