# [M] Port remaining kodecs-h265 decoder, DPB, parser, and builder Rust shells into Rattle

## Goal

Move all remaining production Rust logic in `kodecs-h265`
(`decode/decoder.rs` 635 LOC, `write.rs` 577 LOC, `parser.rs` 478 LOC,
`dpb.rs` 428 LOC, `decode.rs` 290 LOC, `decode/inter.rs` 137 LOC,
`decode/mc.rs` 48 LOC) into `kodecs-h265`'s proven native Rattle core
(`#![total]`, `#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`),
preserving 136/136 ITU-T H.265.1 MD5 parity, 11/11 Main 10 refusals, OOM
atomicity, and buffer pooling.

Non-goals: porting test-only scalar reference oracles (`decode/scalar.rs`,
`decode/mc/check.rs`, `decode/test/encoder.rs`, owned by
[h264-h265-harness-and-reference](/quest/m3/rattle-harnesses-and-fuzz/h264-h265-harness-and-reference.md));
retiring the final thin `Display`/`Error`/feature-gated `mir2rs` shell (owned
by [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md));
or expanding scope beyond progressive 8-bit 4:2:0 Main profile.

## Plan

1. **Port remaining decoder orchestration into `kodecs-h265/src/decode/*.rt`**:
   - Move `Decoder` access-unit loop, DPB/POC tracking, pooled `Frame`/`Picture`/
     `Inter`/`Reconstruction`/`Filter` reuse, and `flush()` (`decode/decoder.rs`,
     `decode.rs`, `decode/inter.rs`, `decode/mc.rs`) into `.rt`, preserving
     `Decoder::start` OOM atomicity (keeping POC tracker updates on lost
     pictures without mutating `self.dpb` before fallible allocation succeeds).
2. **Port remaining parser, DPB, and header builders into `.rt`**:
   - Move `Parser` parameter-set retention/lookup (`parser.rs`), `Dpb<H>`
     handle-table glue (`dpb.rs`), and typed `VpsBuilder`/`SpsBuilder`/
     `PpsBuilder`/`SliceHeaderBuilder` (`write.rs`) into `.rt`, updating
     `kodecs-h265/src/lib.rt` so downstream Rattle crates (`kodecs-vaapi`,
     `kodecs-vkvideo`, `kodecs-videotoolbox`, `kodecs-mediafoundation`,
     `kodecs-mediacodec`, `demo/wasm`) can consume them directly.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h265/mir/`
     records.
   - Record before/after `h265_decode` benchmarks and native/WASM sizes
     confirming zero regression.
   - Run `nix develop --command just ci`, `just reference` (136/136 ITU-T
     H.265.1 MD5 + 11/11 Main 10 refusals), `just miri kodecs-h265`,
     `just semver kodecs-h265`, and `just rattle-package kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just reference`, `just ci`, `just miri kodecs-h265`, `just semver kodecs-h265`, and `just rattle-package kodecs-h265`.

## Required

- [h265-export-parameter-set-methods](/quest/m2/rattle-advanced-features/h265-export-parameter-set-methods.md) - makes `Hrd.sub_layers` shallow and deletes the Rust wrapper methods in `parser.rs` first
- [h265-decoder-pooling-and-size-budgets](/quest/m2/h265-decoder-pooling-and-size-budgets.md) - lands decoder buffer pooling and `avx2-roots` in `decode/decoder.rs` before porting it
- [h264-h265-parser-oom-atomicity](/quest/m1/h264-h265-parser-oom-atomicity.md) - fixes `Parser::pps()` OOM/stale state before porting `parser.rs`

## Related

- [h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md) - extends `VpsBuilder`/`SpsBuilder` and level selection in `kodecs-h265`
- [h265-graduate-decode-api](/quest/m2/h265-graduate-decode-api.md) - stabilizes the public `decode` API
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter once `mir2rs` supports `#[cfg(feature = "decode")]` exports (`kixel-ai/snek#934`)
