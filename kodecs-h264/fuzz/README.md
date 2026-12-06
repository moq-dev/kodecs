# Fuzzing kodecs-h264

`stream` parses an Annex B stream and checks that each SPS, PPS, and slice header
that parses writes back out to the same values. It starts with the checked-in
streams in `tests/data`.

`split` decodes an Annex B stream twice, each NAL unit whole and then pushed in
pieces split at random (a hash of the stream seeds the splits), and checks both give
the same pictures, each ready by the end of the same unit, and the same error for
each unit.

`kernels` runs each x86_64 SIMD and assembly kernel against its scalar twin on
buffers exactly as long as the kernels' memory contract allows, each flush against
an inaccessible guard page at its start and then its end, so any access a byte
outside the contract faults: AddressSanitizer cannot instrument the assembly. It
needs Linux and an AVX2 CPU, and fails without one.

Keep fixed inputs under `fuzz/regressions/<target>/` for replay in `just test`.

```bash
nix develop --command just fuzz stream -- -max_total_time=300
nix develop --command just fuzz split -- -max_total_time=300
nix develop --command just fuzz kernels -- -max_total_time=300
```
