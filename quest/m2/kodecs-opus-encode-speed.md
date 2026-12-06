# [M] Close kodecs-opus's remaining bit-exact encode gap to SIMD libopus

## Goal

Close `kodecs-opus`'s remaining encode speed gap to SIMD C libopus 1.6.1 (+5% to
+10% on wall clock after [#192](https://github.com/moq-dev/kodecs/pull/192)),
while keeping output byte-identical to scalar C libopus 1.6.1 outside the
documented multi-frame mono-latch fix in
[kodecs-opus-mono-latch](/quest/m1/kodecs-opus-mono-latch.md). Non-goal:
relaxing bit-exactness elsewhere or adding unsafe intrinsics.

## Plan

[#132](https://github.com/moq-dev/kodecs/pull/132) settled the bit-exactness
bar (match scalar C libopus 1.6.1 byte for byte; no FMA or reordered sums) and
the kernel architecture (safe Rust compiled twice behind `kernels::Isa::run`,
`#![forbid(unsafe_code)]` on every codec module).
[#192](https://github.com/moq-dev/kodecs/pull/192) took the measurable wins
(libm-free rounding, MDCT fold fusion, batched `remove_doubling` lags, a
vectorized `fir5`, lockstep stereo transient masking, and the tonality GRU's
loop order). Measured there, `swole bench` on x86-64 Linux:

| stream | kodecs-opus | SIMD C | scalar C |
|---|---:|---:|---:|
| celt-fb-stereo | 13.99 ms | 12.78 ms | 16.68 ms |
| hybrid-fb | 23.48 ms | 21.74 ms | 31.88 ms |
| silk-wb | 19.24 ms | 18.37 ms | 26.57 ms |

What remains, from `perf` against SIMD C:

- `silk/encoder/nsq.rs`: `Paths::copy_from` (about 4% of a SILK encode) copies
  a path's lane across about 325 rows each time a second candidate replaces the
  worst path. C's AVX2 kernel does the same with one shuffle a row; matching it
  needs a lane-major layout for the decision-delay ring buffers, so a
  replacement copies contiguous memory.
- `celt/vq.rs`: `place_pulses` costs about twice C's `op_pvq_search_sse2`,
  which is not bit-exact to the scalar search; any faster exact search must
  keep the scan-in-order comparisons.
- Tried and dropped in #192 as not paying: zeroing per-frame buffers (under 1%
  on wall clock; callgrind over-weights `rep stos`), sharing the PVQ search's
  buffers across bands (1.6% slower), and lag-batching `burg_modified`'s
  autocorrelation (Burg is about 3% of a SILK encode).

## Waiting

- Maintainer: After #192, kodecs-opus encodes 5% to 10% slower than SIMD libopus 1.6.1 (and 16% to 28% faster than scalar), with the remaining gap in C kernels that are not bit-exact to scalar or in an NSQ layout redesign. Close this quest and its issue, or keep it for that redesign?
  - Close it (Recommended) - the planned candidates are done or measured as not paying, and what remains costs a redesign of the NSQ kernel for about 4% of SILK encoding
  - Keep it - rewrite to the NSQ lane-major ring buffers and leave it in m2

## Hosts

- linux - x86_64 AVX2 kernels (`kodecs-opus/src/kernels.rs`) and `swole` profiling

## Closes

- [#134](https://github.com/moq-dev/kodecs/issues/134)

## Related

- [Stop multi-frame packets from latching kodecs-opus to mono](/quest/m1/kodecs-opus-mono-latch.md) - documented bit-exact exception from scalar libopus 1.6.1
