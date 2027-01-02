# [S] Strip test-case modules from H.264/H.265 lib.rt and expose zero-alloc H.264 peek_id

## Goal

Clean up the Rattle library surface exposed by `#1016` (`kodecs-h264/src/lib.rt`)
and `kodecs-h265/src/lib.rt`:
1. **Remove test/interpreter case modules from `lib.rt`**: move the 8
   `*_cases` modules (`engine_cases`, `motion_cases`, `kernel_cases`,
   `pixel_cases`, `syntax_cases`, `write_cases`, `decode_cases`,
   `transform_cases`) out of `kodecs-h264/src/lib.rt` into `main.rt`-only
   declarations (and move `pub mod cases;` out of `kodecs-h265/src/lib.rt`),
   moving the corresponding `syntax_cases`, `write_cases`, and H.265 `cases-*`
   entries in both `proofs/Invariants.antt` files to `ForTests` so library
   proofs stay green and downstream `mir/sources.sha256` ledgers stop hashing
   test-driver files.
2. **Expose zero-alloc `Pps::peek_id` / `Sps::peek_id` in `kodecs-h264`**:
   promote the existing private zero-alloc `peek_id` (`kodecs-h264/src/parser.rt:392`,
   using `BitReader::ebsp` over `ID_BYTES = 16`) to `pub` on `Pps`/`Sps`
   (certified `no_more` in `specs/Allows.antt`), and switch
   `kodecs-videotoolbox/src/framing.rt:77-84` from heap-unescaping the full PPS
   payload (`nal::unescape`) to calling zero-alloc `Pps::peek_id`.

Non-goals: splitting separate `rattle/h264-syntax` / `rattle/h265-syntax`
crates (previously rejected in `#1016`'s `h264-library-entry.md`; reopening a
rejected split requires a maintainer decision, and `snek prove --write --stale`
in `snek-v0.4.0` addresses cross-crate re-proving churn); or moving
`kodecs_h264::dpb::Limits::new` into `dpb.rt` (already owned by
[kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md)).

## Plan

Decided 2027-01-02 (orchestrator, `/quest-plan` audit of `#1016` and `#1051`):

- ✅ **Keep `kodecs-h264` and `kodecs-h265` as single Rattle library crates,
  strip `*_cases`/`cases` out of `lib.rt`, expose zero-alloc `peek_id`, and
  adopt `snek prove --write --stale` in `bump-snek-v0-4-0-multi-root.md`**
  (rejected: splitting `rattle/h264-syntax` / `rattle/h265-syntax` without a
  maintainer decision reopening `#1016`'s rejection; re-filing an upstream
  per-module hashing issue already rejected in `kixel-ai/snek#875`).

1. **Strip `*_cases` / `cases` from `lib.rt` and move test proofs to `ForTests`**:
   - Remove the 8 `pub mod *_cases;` items from `kodecs-h264/src/lib.rt`
     (keeping them in `kodecs-h264/src/main.rt`) and `pub mod cases;` from
     `kodecs-h265/src/lib.rt` (keeping it in `kodecs-h265/src/main.rt`).
   - Move `syntax_cases`, `write_cases`, and H.265 `cases-*` entries in both
     `proofs/Invariants.antt` files into `ForTests` so library-mode proving
     passes cleanly.
2. **Expose zero-alloc `Pps::peek_id` / `Sps::peek_id` and adopt in `kodecs-videotoolbox`**:
   - Export zero-alloc `Pps::peek_id` and `Sps::peek_id` from
     `kodecs-h264/src/{pps,sps,parser}.rt` using `BitReader::ebsp` (matching
     `parser.rt:392`), certified `no_more` in `kodecs-h264/specs/Allows.antt`.
   - Replace `nal::unescape(n.payload, raw.len())` + `Pps::ids(&rbsp)` in
     `kodecs-videotoolbox/src/framing.rt:77-84` with zero-alloc
     `Pps::peek_id` (and verify no PPS heap allocation under `tests/out_of_memory.rs`).
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records for
     `kodecs-h264`, `kodecs-h265`, and `kodecs-videotoolbox` (confirming the
     test-case files drop out of `kodecs-videotoolbox/mir/sources.sha256`).
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package kodecs-h264 kodecs-h265 kodecs-videotoolbox`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just reference`, and `just rattle-package`.

## Related

- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - adopts `snek prove --write --stale` (`kixel-ai/snek#875`) to curb cross-crate MIR churn
- [kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md) - moves `dpb::Limits::new` into `dpb.rt`, unblocking AVC `describe` in `kodecs-videotoolbox/src/framing.rt`
