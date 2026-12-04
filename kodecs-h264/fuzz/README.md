# Fuzzing kodecs-h264

`stream` parses an Annex B stream and checks that each SPS, PPS, and slice header
that parses writes back out to the same values. It starts with the checked-in
streams in `tests/data`.

`kernels` runs each x86_64 SIMD and assembly kernel against its scalar twin on
buffers exactly as long as the kernels' memory contract allows, so AddressSanitizer
flags any access a byte outside it. It needs an AVX2 CPU and fails without one.

Keep fixed inputs under `fuzz/regressions/<target>/` for replay in `just test`.

```bash
nix develop --command just fuzz stream -- -max_total_time=300
nix develop --command just fuzz kernels -- -max_total_time=300
```
