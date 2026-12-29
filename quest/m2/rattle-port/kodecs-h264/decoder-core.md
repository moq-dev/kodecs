# [M] Port kodecs-h264 slice decoding and decoder coordination to native Rattle

## Goal

Port the remaining `kodecs-h264` slice decoding (`decode/slice.rs`,
`decode/slice/cabac.rs`, `decode/slice/inter.rs`) and decoder coordination
policy (`decode/decoder.rs`) to proven native Rattle on top of the graduated
CABAC engine, motion compensation, shared `Dpb<H>`, syntax/transforms,
intra/deblock, and decoder entropy/macroblock/picture/state cores, keeping
99/99 bit-exact ITU-T H.264.1 conformance and streaming partial-NAL decoding
intact.

## Plan

Decided 2026-12-26 (maintainer, `/quest-plan`) and further split 2026-12-28
(`/quest-plan` parallelism audit): intra/deblock moved to
[intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
(Wave 1) and CAVLC/MB/CABAC-binarization/picture/state/SEI/unescape + Verus
retirement moved to
[decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
(Wave 2), leaving slice reconstruction and decoder coordination here as a
focused Wave 3 `[M]` quest that runs in parallel with
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md).

- Port `kodecs-h264/src/decode/{slice,slice/cabac,slice/inter}.rs` (CABAC
  macroblock-layer parsing, MV/direct/colocated prediction, edge-emulated
  luma/chroma interpolation, explicit/implicit weighting, and macroblock
  reconstruction over `intra.rt`, `deblock.rt`, `engine.rt`, `mc`, `transform`,
  and the entropy/MB/picture/state `.rt` cores) into `#![total]` /
  `#![never_panics]` `.rt` modules.
- Port pure level/NAL-budget, scope-check, reorder, and access-unit state
  policy from `kodecs-h264/src/decode/decoder.rs` into `.rt`, while keeping
  `Arc<Picture>` pool management, `VecDeque` output queues,
  `Dpb<Arc<Picture>>` handle ownership, `Decoding<'_>` borrow-lifetime
  ergonomics, and the thin `check_gap`/`inferred_order` shell calls into
  `syntax::PocTracker` (which
  [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)
  backs with `poc.rt` without duplicating type-1/type-2 POC math) in the
  `#[forbid(unsafe_code)]` Rust shell. Keep the clean-room rule from
  `AGENTS.md` and fail unsupported streams loudly.
- Preserve `decode/slice/inter.rs`'s `chroma_padded` helper while
  [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) still calls it (or
  delete it cleanly if `encoder.md` already migrated off it).
- Update `kodecs-h264/README.md` and decoder trust-boundary docs to distinguish
  Rattle MIR proofs, generated `mir2rs` runtime checks, thin-shell checks, and
  conformance, fuzz, sanitizer, and reference tests. If this quest is the final
  remaining child in `quest/m2/rattle-port/kodecs-h264/` (after
  [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) has landed), also
  remove any leftover unused items in `decode/tables.rs` and file the upstream
  `kixel-ai/rattle2` retirement issue for `rattle/kodecs_h264` and
  `rattle/h264_transform` once unique parity vectors are permanent tests here.
- Prove all `.rt` modules on Linux, commit refreshed `kodecs-h264/mir/`
  records, and run 99/99 conformance in debug, release, ASan, and `wasm32`,
  `just reference`, `nix develop --command just ci`, and offline
  `cargo package` without `snek`.

## Hosts

- linux - run decoder, conformance, reference, sanitizer, and Rattle proof
  checks here.

## Required

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)

## Related

- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md) - `decode/decoder.rs` calls `PocTracker` via its stable public API
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - parallel Wave 3 sibling
