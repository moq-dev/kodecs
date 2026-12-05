# The decoder

## Goal

kodecs-h264 decodes progressive 8-bit 4:2:0 H.264 up to High profile and passes the
conformance streams in scope, with the [root goal's](/quest/m1/kodecs-h264/README.md) safety
proofs holding throughout. Its own work, once every child lands: settle the
public API, a `Decoder` that takes NAL units (or parts of them) and returns
frames or a typed error. Then present the maintainer with whether moq-video
should replace OpenH264's decoder with it, with benchmark numbers.

## Plan

Spike verdict (2026-12-01): continue. The spike
([moq-dev/kodecs#17](https://github.com/moq-dev/kodecs/pull/17), whose
`kodecs-h264-spike/README.md` holds the numbers; the decoder took its `mc`
module and deleted it) proved new SPS, PPS, and slice-header parsers and one
motion compensation call site with Verus:

- Verification takes about 3 seconds, so `just verify` runs in `just ci` and
  the merge queue's gate.
- Proof lines per code line: 0.31 for the parsers, 1.18 for the kernel call
  site (its edge emulation carries most of it). Verus struggled only with
  nonlinear arithmetic, which needs explicit hints, tuples in derived `Clone`,
  and one large function that hit its resource limit until split. Prove each
  call site in small functions from the start.
- Kani wasn't needed for the parsers: Verus proved the Exp-Golomb reader
  without trouble. Kani proves the scalar kernels equal the spec's equations
  (`decode/proofs.rs`), and the `kernels` fuzz target checks each SIMD and
  assembly kernel against its scalar twin on buffers between guard pages,
  which catch the assembly's stray accesses where AddressSanitizer cannot.
- `global_asm!` beat AVX2 intrinsics by 6 to 16% per kernel over two
  measurements (14 to 16% on the two-pass HV filter, where LLVM added
  redundant clamps and constant reloads) and 7 to 8% across a whole
  prediction, which justifies hand-written assembly for the hot kernels. The
  safe call around it costs about 4 ns (6%), well short of rav1d's stack
  cost, provided the glue keeps buffers on the stack: heap buffers and a
  scalar average made a prediction 2.6 times slower. About 1.5 ns of that is
  a runtime check of the kernel contract in the safe wrapper: Rust erases the
  preconditions Verus proves, so without it a caller Verus never saw could
  break memory safety through a safe function.
- Differential fuzzing found six bugs in the new parsers and five spec
  violations the derived ones accept, so it stays the check on each new
  parser.
- Rejecting level overruns outright, as the proofs need, will refuse streams
  that mislabel their level; the harness's conformance streams show whether
  any in scope do.

Safety model (decided 2026-11-28): memory safety comes from safe Rust, plus
Verus proofs that every call into an `unsafe` kernel wrapper meets its
contract. The parsers and reference picture management are proven to bound
work and allocation by level limits. Panic-freedom on hostile input elsewhere
is tested by fuzzing, not proven.

Architecture, recommended for the first child so later ones don't refactor it:

- Lay out per-macroblock state as structure-of-arrays in a ring of the current
  and previous macroblock rows, with neighbors at fixed offsets, as edge264
  does, instead of OpenH264's per-macroblock structs and copies into scratch
  buffers.
- Reconstruct straight into the output picture, with padded borders so motion
  compensation needs edge emulation only for blocks that cross them.
- Deblock each macroblock row one row behind reconstruction, while its pixels
  are still in cache.
- Keep the decode loop resumable at macroblock boundaries, so the
  [latency child](/quest/m1/kodecs-h264/decoder/latency.md) can feed it partial slices.
- One frame on one core is the unit; no frame threading (it adds a frame of
  latency per thread).
