# [M] Graduate kodecs-h264 syntax and transform kernels

## Goal

Graduate `rattle/kodecs_h264` syntax parsing over `rbsp` and
`rattle/h264_transform` SATD, forward/inverse transform, and quantization
kernels into `kodecs-h264`. Retire the syntax Verus proofs and handwritten
transform SIMD once the Rattle contracts cover them.

## Plan

Decided 2026-12-26 (maintainer, `/quest-plan`): land syntax and transform
kernels as the first independently usable H.264 port child. It requires the
graduated `rattle/rbsp` and uses the shared workspace plumbing.

- Graduate `rattle/kodecs_h264` on top of `rbsp` (adding the zero-alloc
  streaming EBSP reader from
  [kixel-ai/snek#290](https://github.com/kixel-ai/snek/issues/290) to
  `rattle/rbsp` is owned solely by
  [fast-scanning-and-h265-zero-alloc](/quest/m2/rattle-advanced-features/fast-scanning-and-h265-zero-alloc.md)
  so the two quests do not duplicate `rbsp` work; if this quest lands first,
  either keep `syntax/header.rs` until `rbsp` has the streaming reader or let
  `fast-scanning-and-h265-zero-alloc.md` migrate H.264 slice headers onto it
  when it lands second). Replace
  `kodecs-h264/src/syntax/{bits,header,nal,parser,pps,scaling,slice,sps}.rs`
  while preserving `Config::max_level` byte-0 NAL budgeting, and remove the
  `dpb` feature gate around generated Rattle modules in `kodecs-h264/build.rs`
  and `kodecs-h264/src/lib.rs` so `--no-default-features` syntax builds use the
  graduated parser (required by
  [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)).
- Graduate `rattle/h264_transform` (`satd4x4`, `forward4x4`, `quant4x4`,
  `satd16x4`, `satd16x16`, and inverse kernels) in place of
  `kodecs-h264/src/decode/transform/simd.rs` and the SATD, transform, and
  quantization paths of `src/encode/kernels.rs` (leaving `across`/`halves`/
  `sads` `unsafe` SIMD for
  [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md), while safe `Block`
  search helpers stay in `#[forbid(unsafe_code)]` Rust).
- Retire only the covered syntax-parser Verus proofs (`header.rs` included) and
  transform SIMD. Keep CAVLC and macroblock decoder proofs working by
  preserving the `BitReader::wf()` contract as a compatibility spec on the
  graduated reader (an isolated `external_body` shell is acceptable). Remove
  that compatibility shim only when
  [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
  graduates the dependent proofs.
- Prove `.rt` modules with `targets = ["host", "asan", "wasm32", "armv7", "simd"]`
  where vectorized, run syntax and transform differential tests, 99/99
  conformance, `just reference`, `just compression`, `nix develop --command
  just ci`, and offline `cargo package` without `snek`.
- Migrate unique `kixel-ai/snek` (`parity/kodecs`) syntax and transform vectors
  into permanent tests and file retirement of `rattle/kodecs_h264` and
  `rattle/h264_transform` in `kixel-ai/snek` after the full port retires
  their shadow copies.

## Hosts

- linux - run syntax, transform, conformance, and Rattle proof checks here.

## Related

- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md) - parallel Wave 1 sibling
- [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md) - parallel Wave 1 sibling
- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md) - Wave 2 child retiring `BitReader::wf()` shim
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md) - Wave 2 child relying on `--no-default-features` Rattle wiring
- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md)
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)
- [fast-scanning-and-h265-zero-alloc](/quest/m2/rattle-advanced-features/fast-scanning-and-h265-zero-alloc.md) - single owner of `rattle/rbsp`'s streaming EBSP reader
