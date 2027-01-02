# [M] Port kodecs-h264 encoder rate control, bit-cost tables, half-pel cache, and entropy/slice primitives into Rattle

## Goal

Move `kodecs-h264`'s encoder rate control, bit-cost tables, half-pel
interpolation cache, and entropy/slice/kernel primitives (`encode/rate.rs` 246
LOC, `encode/bits.rs` 172 LOC, `encode/halves.rs` 240 LOC, `encode/colour.rs`
122 LOC, `encode/cabac.rs` 236 LOC, `encode/cavlc.rs` 73 LOC,
`encode/slice.rs` 154 LOC, `encode/kernels.rs` 229 LOC, `encode/intra.rs` 37
LOC, `encode/transform.rs` 19 LOC, and the non-loop frame-setup/config/
reference-list helpers in `encode/mod.rs`) into `kodecs-h264`'s proven native
Rattle core (`#![total]`, `#![never_panics]`, `specs/Allows.antt`).

Non-goals: moving the macroblock frame loop (`encode/mod.rs:893-945`) into
`.rt` before macroblock analysis (`encode/macroblock*.rs`) is ported — because
that loop calls Rust `Coder::write` per macroblock via `rows::run`, moving it
here would either require Rattle-to-Rust callbacks (`kixel-ai/snek#932`) or
per-macroblock FFI round-trips, so both the frame loop and macroblock analysis
move together in
[kodecs-h264-encoder-macroblock-me](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-macroblock-me.md);
porting multi-threaded wavefront row scheduling (`encode/rows.rs`, owned by
[kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md)
and gated on [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933));
or regressing live BD-rate, VBV/IDR burst control, or encode throughput.

## Plan

1. **Port rate control and encoder primitives into `.rt`**:
   - Port `encode/rate.rs` (`f64` VBV/IDR budgeting using Rattle `f64::*_nearest`
     / finite-float invariants so `NaN`/overflow/divide-by-zero are statically
     ruled out), inheriting all cold-start IDR burst and frequent-IDR
     regression tests in `encode/test.rs` and ensuring `Control::plan`
     (`rate.rs:190`) does not subtract `KEY_OFFSET` when `lowest(room) == 51`
     (if not already fixed in `#1062`).
   - Port `encode/bits.rs`, `encode/colour.rs`, `encode/halves.rs` (SIMD
     half-pel reference planes), `encode/cabac.rs`, `encode/cavlc.rs`,
     `encode/slice.rs`, `encode/kernels.rs`, `encode/intra.rs`,
     `encode/transform.rs`, and the config/QP-table/reference-picture setup
     helpers of `encode/mod.rs` into `.rt` (pre-allocating `Halves` and
     reference storage before `control.commit()` so no infallible allocation
     can abort after committing rate control).
   - Preserve zero per-frame uniform-QP heap allocation and RC-retry buffer
     reuse from
     [h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md).
2. **Keep the macroblock frame loop in Rust until macroblock analysis moves with it**:
   - Leave `encode/mod.rs:893-945`'s macroblock loop calling Rust
     `Coder::write` intact while consuming the proven `.rt` rate-control,
     halves, and entropy/slice primitives cleanly, so
     [kodecs-h264-encoder-macroblock-me](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-macroblock-me.md)
     absorbs both the single-threaded frame loop and `encode/macroblock*.rs`
     into `.rt` in one zero-hop step.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Record before/after `just bench origin/main` encode timings (1/2/4/8
     threads, Baseline/Main/High) and `just compression` BD-rate/PSNR/VMAF
     tables across all 6 sources in PR `## Validation`, confirming bit-exact
     reconstructions and no speed or quality regression.
   - Run `nix develop --command just ci`, `just reference`,
     `just miri kodecs-h264`, `just semver kodecs-h264`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just compression`, `just reference`, `just ci`, `just miri kodecs-h264`, and `just rattle-package kodecs-h264`.
- x86_64 - verify controlled x86-64 encode speed and compression parity.

## Required

- [h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md) - eliminates per-frame allocs in `encode/mod.rs` and `encode/bits.rs` and sets the benchmark baseline

## Related

- [h264-encode-multicore-scaling](/quest/m2/physics-limits/h264-encode-multicore-scaling.md) - also edits `encode/halves.rs` and `encode/mod.rs` (coordinate order so changes are not written twice)
- [kodecs-h264-encoder-macroblock-me](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-macroblock-me.md) - ports `encode/macroblock*.rs`
- [kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md) - ports `encode/rows.rs` once `mir2rs` supports `std::thread`
