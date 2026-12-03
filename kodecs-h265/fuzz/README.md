# Fuzzing kodecs-h265

One target, `h265`, parses an Annex B stream's parameter sets and slice segment
headers and checks what the parses must agree on. Its body is
`kodecs_h265::fuzz::stream`, which the crate's tests also run over `tests/data`.

```bash
just fuzz h265 -- -max_total_time=300
```

`tests/data` seeds the corpus with libx265 streams and a camera's; libFuzzer
writes what it discovers to `corpus/h265/`, which `.gitignore` keeps out of git.
A crashing input, once fixed, goes in `regressions/h265/` (empty until the first), which `just test` replays.
