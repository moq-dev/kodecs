# Port kodecs-h264 to native Rattle

## Goal

Graduate `rattle/kodecs_h264` syntax over graduated `rbsp`,
`rattle/h264_transform` kernels, the remaining `kodecs-h264` decoder, and its
Constrained Baseline and Main (CABAC) encoder into proven native Rattle. Seven
independently landable `[M]` children across three parallel waves keep 99/99
bit-exact ITU-T H.264.1 conformance, 1..N-thread encoder determinism,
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
  - [encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
    (`encode/{cabac,bits,rate}.rs` — zero `syntax`/Verus deps)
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
    (`encode/{macroblock,macroblock/inter,halves,scroll,intra,transform,colour,mod}.rs`
    plus remaining `encode/kernels.rs` `across`/`halves`/`sads` SIMD and
    `Block` helpers)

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
  `kixel-ai/rattle2` retirement issue for `rattle/kodecs_h264` and
  `rattle/h264_transform`.

## Hosts

- linux - run `just ci`, conformance, reference, compression, and Rattle proof
  checks here.

## Related

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
- [encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)
- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md)
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)
