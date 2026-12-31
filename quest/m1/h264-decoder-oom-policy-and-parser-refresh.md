# [S] Fix kodecs-h264 trailing-NAL OOM swallowing and quadratic parser refresh

## Goal

Stop `kodecs-h264`'s `Decoder::decode_access_unit` from silently swallowing
`Error::OutOfMemory` on non-slice NAL units after a picture's first slice,
eliminate the quadratic 288-slot parameter-set deep copy in `Parser::refresh()`
on every malformed NAL (which also masks the original parse error on OOM), and
cover `Profile::High` and trailing-NAL OOM in `tests/out_of_memory.rs`.

Non-goals: refactoring `kodecs-h264`'s decode performance regression or slides
rate control (owned by
[h264-decode-and-slides-rc-regressions](/quest/m1/h264-decode-and-slides-rc-regressions.md)
/ PR `#951`); converting Rust-shell caches (`halves`, `Arc<Picture>`) to
fallible allocations.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix the decoder OOM policy bug and `Parser::refresh()` amplification in a
  dedicated `kodecs-h264` quest independent of encoder LTR/uniform fixes
  (rejected: bundling with encoder changes; deferring `Error::OutOfMemory`
  swallowing to `m2`).

1. **Fail loud on `Error::OutOfMemory` in `decode_policy.rt` (`kodecs-h264/src/decode/decoder.rs:534-557`, `kodecs-h264/src/decode_policy.rt:230-237`)**:
   - `decoder.rs:538-539` maps `decode::Error::Stream(Error::OutOfMemory)` to
     `Failure::Set` with the comment *"No unit without memory for it may pass as
     one that costs nothing"*, yet `decode_policy.rt:232` returns
     `Cost::Nothing` for `Failure::Set` whenever `own != Own::Awaited`
     (`Own::Open`, `Own::Decoded`, `Own::Lost`).
   - Add a dedicated OOM failure classification (or branch) so
     `Error::OutOfMemory` always costs `Cost::WholeUnit` regardless of `own`
     and is never swallowed by `continue`.
2. **Eliminate quadratic `Parser::refresh()` on malformed NALs (`kodecs-h264/src/syntax/parser.rs:121-151, 207-240`)**:
   - On every `Err` from the Rattle parser (including a 1-byte garbage NAL),
     `refresh()` iterates all 32 SPS slots and 256 PPS slots, deep-cloning
     every stored parameter set and replacing the original parse error with
     `Error::OutOfMemory` if any copy fails.
   - Only update/evict parameter-set slots whose state actually changed (or
     sync the single mutated slot ID) and never let cache synchronization mask
     the underlying parse error or leave the cache partially emptied.
3. **Expand `kodecs-h264/tests/out_of_memory.rs`**:
   - Add a regression test injecting OOM on a trailing non-slice NAL (SPS/PPS/
     SEI) after the first slice of an access unit and asserting
     `Error::OutOfMemory` is returned rather than swallowed.
   - Add `Profile::High` (8x8dct + AQ `Source::adapt`) to the encoder OOM loops
     (`out_of_memory.rs:212, 254`).
   - Add a regression test proving malformed NALs after populating SPS/PPS
     slots do not trigger O(SPS+PPS) copies or mask parse errors.
4. **Verification**:
   - Run `just rattle-prove` on Linux (for `decode_policy.rt`), commit
     refreshed `kodecs-h264/mir/` records, run before/after `swole` H.264
     decode checks per `AGENTS.md`, and run `nix develop --command just ci`,
     `just reference`, and `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just reference`, and `just rattle-package`.

## Related

- [h264-decode-and-slides-rc-regressions](/quest/m1/h264-decode-and-slides-rc-regressions.md) - coordinate if touching `decode/decoder.rs` alongside `#951`
- [h264-encoder-ltr-wrap-and-ref-uniform](/quest/m1/h264-encoder-ltr-wrap-and-ref-uniform.md) - sibling `kodecs-h264` encoder quest
