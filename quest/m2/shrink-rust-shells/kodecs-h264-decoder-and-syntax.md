# [M] Port remaining kodecs-h264 decoder, DPB, and syntax Rust shells into Rattle

## Goal

Move the remaining production Rust logic in `kodecs-h264`'s decoder, DPB, and
syntax modules (`decode/decoder.rs` 1,601 LOC, `decode/tables.rs` 837 LOC,
`dpb.rs` 523 LOC, `syntax/write.rs` 341 LOC, `syntax/parser.rs` 247 LOC,
`decode/mc/interpolate.rs` 233 LOC, `syntax/bits.rs` 233 LOC,
`decode/slice.rs` 185 LOC, `decode/picture.rs` 133 LOC,
`decode/transform.rs` 132 LOC, `syntax/poc.rs` 120 LOC, and remaining thin
decode/syntax helpers) into `kodecs-h264`'s proven native Rattle core
(`#![total]`, `#![never_panics]`, `specs/Allows.antt`) so only the thin
`mir2rs` public API adapter remains ahead of
[retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md).

Non-goals: porting `kodecs-h264`'s encoder (`encode/*.rs`, owned by
[kodecs-h264-encoder-rc-and-frame](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rc-and-frame.md),
[kodecs-h264-encoder-macroblock-me](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-macroblock-me.md),
and
[kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md));
breaking `kodecs-h264`'s public Rust semver or 99/99 bit-exact ITU-T H.264.1
conformance; or regressing decode speed.

## Plan

1. **Move remaining decoder orchestration and tables into `kodecs-h264/src/*.rt`**:
   - Port `Decoder` AU/NAL streaming state machine, slice-progress tracking,
     picture pool/recycling, reorder queue, and `flush()` (`decode/decoder.rs`,
     `decode/slice.rs`, `decode/picture.rs`, `decode/state.rs`) into `.rt`,
     eliminating per-slice/per-NAL Rust↔Rattle boundary hops while preserving
     fallible OOM atomicity.
   - Move CAVLC/zig-zag/scan tables (`decode/tables.rs`) and edge-replicated
     block interpolation wrapper (`decode/mc/interpolate.rs`,
     `decode/transform.rs`, `decode/deblock*.rs`, `decode/intra.rs`) into `.rt`
     so no decode math or lookup tables remain in Rust.
2. **Move DPB and syntax/builder orchestration into `.rt`**:
   - Move remaining `dpb.rs` (`Dpb<H>` handle-table glue), `syntax/parser.rs`
     (parameter-set table and `Parser::next`/`parse`), `syntax/write.rs`
     (`SpsBuilder`/`PpsBuilder`/`SliceHeaderBuilder`), `syntax/bits.rs`,
     `syntax/nal.rs`, and `syntax/poc.rs` logic into `.rt`, keeping `lib.rt`
     updated for library dependents (`kodecs-h264/src/lib.rt`).
   - Keep `kodecs-h264/snek.toml` `avx2 = "leaves"` + `avx2-roots` tuned so
     x86-64 native binary size and `wasm32 +simd128` size stay within
     `scripts/size-budgets.json`.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Record before/after `just bench origin/main` decode timings (`BA1_FT_C`,
     `HCAFR4_HHI_A`, `nvenc-camera-baseline-720p`, `nvenc-camera-high-1080p`)
     confirming zero speed regression.
   - Run `nix develop --command just ci`, `just reference` (99/99 bit-exact
     ITU-T H.264.1), `just miri kodecs-h264`, `just semver kodecs-h264`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just reference`, `just ci`, `just miri kodecs-h264`, `just semver kodecs-h264`, and `just rattle-package kodecs-h264`.

## Required

- [h264-library-entry](/quest/m1/h264-library-entry.md) - establishes `kodecs-h264/src/lib.rt` before expanding the `.rt` core
- [h264-decode-perf-recovery](/quest/m1/h264-decode-perf-recovery.md) - establishes the post-recovery decode speed baseline in the same decoder files
- [h264-h265-parser-oom-atomicity](/quest/m1/h264-h265-parser-oom-atomicity.md) - fixes parser OOM atomicity in `syntax/parser.rs` before porting it

## Related

- [h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md) - extends `SpsBuilder` and `level.rt` in the same crate
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the remaining thin adapter once `mir2rs` feature-gated crate emission lands
