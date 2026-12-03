# Fuzzing kodecs-h264

`stream` parses an Annex B stream and checks that each SPS, PPS, and slice header
that parses writes back out to the same values. It starts with the checked-in
streams in `tests/data`. Keep fixed inputs under `fuzz/regressions/stream/` for
replay in `just test`.

```bash
nix develop --command just fuzz stream -- -max_total_time=300
```
