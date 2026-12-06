# [M] Close kodecs-opus's remaining bit-exact encode gap to SIMD libopus

## Goal

Close `kodecs-opus`'s remaining encode speed gap to SIMD C libopus 1.6.1 (+14%
to +29% on wall clock after [#132](https://github.com/moq-dev/kodecs/pull/132))
by removing per-frame max-size stack zeroing and adding safe bit-exact SIMD
kernels for the remaining scalar hot spots, while keeping output byte-identical
to scalar C libopus 1.6.1 outside the documented multi-frame mono-latch fix in
[kodecs-opus-mono-latch](/quest/m1/kodecs-opus-mono-latch.md). Non-goal:
relaxing bit-exactness elsewhere or adding unsafe intrinsics.

## Plan

Follow-up from [#132](https://github.com/moq-dev/kodecs/pull/132), which
settled both the bit-exactness bar (✅ kept: match scalar C libopus 1.6.1 byte
for byte; rejected: FMA/reordered-sum non-bit-exact float kernels) and the
kernel architecture (✅ safe Rust compiled twice behind `kernels::Isa::run`,
keeping `#![forbid(unsafe_code)]` on every codec module).

Verified candidates from `perf` and callgrind profiles at `HEAD`:

- **Eliminate per-frame max-size stack buffer zeroing** without adding `unsafe`
  (reuse scratch buffers on encoder structs or fuse loops):
  - `encoder/mod.rs:817`: zeroes 24.6 KB `pcm_buf` per `encode_frame` call.
  - `celt/mdct.rs:89, 119`: zeroes `folded` (3.8 KB) and `scratch` (3.8 KB) on
    every MDCT call, including 16-32 short-block calls per stereo frame;
    `folded` can fuse into the pre-rotate loop.
  - `celt/encoder/mod.rs:356, 461, 534`, `prefilter.rs:54, 85`,
    `analysis.rs:52, 221`: max-size frame buffers zeroed every frame.
  - `celt/coder.rs` (`Snapshot::take`) and `silk/encoder/frame.rs:127, 133`:
    avoid copying `nsq::State` and `ec_buf_copy` on `iter == 0` when VBR exits
    immediately; check `#[inline]` and hot assertions in `range/encoder.rs`.
- **Safe bit-exact `kernels::Isa` AVX2 kernels** (paired with scalar-twin
  bit-exact tests matching [#132](https://github.com/moq-dev/kodecs/pull/132)):
  - `celt/pitch.rs`: `remove_doubling` (batching lags across lanes preserves
    per-lag summation order) and `pitch_downsample` + `fir5`.
  - `celt/encoder/analysis.rs`: `tone_lpc` (3 dot products) and
    `transient_analysis` (2-wide stereo across the IIR passes + zeroing/bounds
    cleanup).
  - `silk/encoder/dsp.rs`: `burg_modified` (~19M instructions vs C's 10M on
    `silk-wb`; batching 4 `f64` lags preserves exact summation order).

Measure before and after with `swole quick` (instructions) and `swole bench`
(wall clock) against `libopus-1.6.1-simd` and `libopus-1.6.1` scalar, and
verify all `kodecs-opus-harness` bit-exact tests pass (respecting the
documented multi-frame mono-latch exception from
[kodecs-opus-mono-latch](/quest/m1/kodecs-opus-mono-latch.md)).

## Hosts

- linux - x86_64 AVX2 kernels (`kodecs-opus/src/kernels.rs`) and `swole` profiling

## Closes

- [#134](https://github.com/moq-dev/kodecs/issues/134)

## Related

- [Stop multi-frame packets from latching kodecs-opus to mono](/quest/m1/kodecs-opus-mono-latch.md) - documented bit-exact exception from scalar libopus 1.6.1
