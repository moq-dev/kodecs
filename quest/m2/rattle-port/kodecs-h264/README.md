# Port kodecs-h264 to native Rattle

## Goal

Graduate `rattle/kodecs_h264` syntax over graduated `rbsp`,
`rattle/h264_transform` kernels, the remaining `kodecs-h264` decoder, and the
conformance-critical emitters, pixel reconstruction kernels, and remaining
`unsafe` SIMD of its Constrained Baseline and Main (CABAC) encoder into proven
native Rattle (keeping encoder search heuristics, rate control, macroblock
coordination, and row threading in `#[forbid(unsafe_code)]` Rust). Seven
independently landable `[S]`/`[M]` children across three parallel waves keep
99/99 bit-exact ITU-T H.264.1 conformance, 1..N-thread encoder determinism,
clean-room compliance, and offline crates.io `.rs` packaging intact.

Non-goals are implementing half-pel encoder caching, complexity ME reuse, and a
64-bit `BitWriter` (landed in [#733](https://github.com/moq-dev/kodecs/pull/733)),
opt-in Main/CABAC encoding (landed in [#719](https://github.com/moq-dev/kodecs/pull/719)),
or breaking public API redesign ([#729](https://github.com/moq-dev/kodecs/pull/729))
from scratch if they have not yet landed — however, if any of those unblocked
Rust quests land on `main` before the corresponding child ports, migrate and
preserve them cleanly in the Rattle port rather than regressing them.

## Plan

Decided 2026-12-26 (maintainer, `/quest-plan`): split the former `[L]`
`kodecs-h264` port into syntax/transforms, decoder core, and encoder `[M]`
quests.

Refined 2026-12-28 (`/quest-plan` parallelism audit): after Main/CABAC
([#719](https://github.com/moq-dev/kodecs/pull/719)), half-pel caching
([#733](https://github.com/moq-dev/kodecs/pull/733)), scroll search, rate
control ([#748](https://github.com/moq-dev/kodecs/pull/748)), `syntax/header.rs`
([#731](https://github.com/moq-dev/kodecs/pull/731)), and `syntax/poc.rs`
landed on `main`, `decoder-core.md` (~7,300 prod LOC) and `encoder.md` (~4,900
prod LOC) had grown into monolithic bottlenecks serialized behind
`syntax-and-transforms.md`. Split them into seven right-sized `[M]` quests in
three parallel waves with disjoint Rust module ownership:

- **Wave 1 (unblocked immediately, parallel with PR `#766`)**:
  - [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
    (`syntax/{bits,header,nal,parser,pps,scaling,slice,sps}.rs`,
    `decode/transform*`, and `encode/kernels.rs` SATD, transform, and
    quantization kernels)
  - [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
    (`decode/intra.rs`, `decode/deblock{,/strength}.rs` — zero `syntax`/Verus
    deps; retires handwritten `unsafe` SIMD in `deblock.rs`)
  - [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
    (`encode/cabac.rs` — zero `syntax`/Verus deps; `encode/{bits,rate}.rs` stay
    in `#[forbid(unsafe_code)]` Rust as untrusted heuristics)
- **Wave 2 (unblocked once `syntax-and-transforms.md` lands, parallel)**:
  - [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
    (`decode/{cavlc,macroblock,cabac,picture,state,sei,unescape}.rs` — retires
    all remaining Verus proofs inside `kodecs-h264/src/`)
  - [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)
    (`syntax/{write,poc}.rs`, `encode/{cavlc,slice}.rs` — completes `syntax/`
    under `--no-default-features`)
- **Wave 3 (final integration, parallel with each other)**:
  - [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md)
    (`decode/{slice,slice/cabac,slice/inter}.rs`, `decode/decoder.rs`)
  - [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)
    (conformance-critical `encode/{intra,transform}.rs`, edge-clamped chroma,
    and remaining `encode/kernels.rs` `across`/`halves`/`sads` SIMD retiring
    all encoder `unsafe`; untrusted ME/RDO/scroll/half-pel search heuristics
    and `encode/rows.rs` threading stay in `#[forbid(unsafe_code)]` Rust)

Decided 2026-12-28 (maintainer, `/quest-plan` Rattle feature audit):

- ✅ **Adopt Rattle's `examples/zlib` untrusted-heuristic + verified-emitter
  split for the encoder port**
  ([encoder-cabac-and-rate.md](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md),
  [encoder.md](/quest/m2/rattle-port/kodecs-h264/encoder.md)): keep `f64` rate
  control (`encode/rate.rs`, including its tested-only A.3.1 `MinCR` level-cap
  enforcement), CABAC bit-cost RDO (`encode/bits.rs`), ME/mode search and
  macroblock coordination (`encode/macroblock.rs` including `Coder::{write,
  code, add, pcm}` `I_PCM` fallback glue, `encode/macroblock/inter.rs`,
  `encode/scroll.rs`, `encode/halves.rs` search cache, `encode/mod.rs`), and
  row threading (`encode/rows.rs`) in tested-only `#[forbid(unsafe_code)]`
  Rust proposing candidate `Mb` decisions, and prove the conformance-critical
  emitters (`write.rt`, `encode_cavlc.rt`, `encode_cabac.rt`,
  `encode_slice.rt`), pixel reconstruction kernels (`intra`, `transform`,
  `mc`, `deblock`), and remaining `unsafe` SIMD kernels in native Rattle
  (rejected: porting `f64` rate control and ME search heuristics into `.rt`;
  deferring until after PR #801).
- ✅ **Scale H.264 proofs with `PREFIX-default_tactic` and
  `native.Bool.eq_of_all_below`** rather than growing one monolithic global
  `default_tactic` across all H.264 proof modules (see
  [proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md)).

Shared rules for every child:

- Work strictly from the ITU-T H.264 specification, papers, and permissively
  licensed OpenH264 or edge264 material. Never read x264, FFmpeg, or other
  copyleft codec source while writing this code.
- Write pure cores as `.rt` modules with `#![total]`, `#![never_panics]`, and
  zero `unsafe`. Keep `cfg`, threading, and public API glue in thin Rust shell
  modules. Retire Verus only when the corresponding Rattle proof covers the
  invariant, and document the remaining tested-only boundary.
- Preserve the existing `kodecs-h264` Verus surface until each child retires
  its proofs. The decoder output remains bit-for-bit with the reference and
  unsupported streams fail loudly.
- Materialize plain `.rs` sources in the crates.io archive and verify the
  unpacked package offline with no `snek` on `PATH`.
- Every child also touches the shared Rattle registration files (`src/main.rt`,
  `snek.toml`, `src/decode/cases.rs`) and crate-wide `mir/` digests; when a
  parallel sibling lands first, merge `origin/main` cleanly and rerun
  `just rattle-prove` on Linux rather than merging `mir/` records by hand.
- Whichever of [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md)
  or [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) lands last cleans up
  any leftover unused items in `decode/tables.rs` and files the upstream
  `kixel-ai/snek` retirement issue for `rattle/kodecs_h264` and
  `rattle/h264_transform`.

## Hosts

- linux - run `just ci`, conformance, reference, compression, and Rattle proof
  checks here.

## Related

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
- [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)
- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md)
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)
