# Fuzzing kodecs-h265

The `h265` target parses an Annex B stream's parameter sets and slice segment
headers and checks what the parses must agree on. Its body is
`kodecs_h265::fuzz::stream`, which the crate's tests also run over `tests/data`.

`h265_decode` reads the slice data of each picture into coding tree units, and
checks that each unit covers its block and that its levels fit their transform
blocks, and that nothing but inter prediction stops their reconstruction and loop filters. It also
orders the pictures, keeps them in the decoded picture buffer, and predicts their
inter blocks from each other. Its body is `kodecs_h265::fuzz::decode`, and the
crate's tests run it over `tests/data` too, damaged and whole.

`h265_kernels` compares the kernels with their scalar twins. The first byte picks
between an intra block with a residual added to it, a deblocked edge with some sample
adaptive offsets, and the interpolation and weighting of an inter block, with guard pages around each of its buffers. Its body
is `kodecs_h265::fuzz::kernels`, and the crate's tests run it for every intra mode
and size, random edges, and every inter block size and fraction.

```bash
just fuzz h265 -- -max_total_time=300
just fuzz h265_decode -- -max_total_time=300
just fuzz h265_decode_api -- -max_total_time=300
just fuzz h265_kernels -- -max_total_time=300
```

`h265_decode_api` gives whole streams to the public `Decoder`, and then the same with access units that are joined, cut,
ended early, or of two PPSs. It checks that each
picture has its size, and either comes out once or is reported lost. Its body is `kodecs_h265::fuzz::decode_api`.

`tests/data` seeds the corpus with libx265 streams and a camera's; libFuzzer
writes what it discovers to `corpus/<target>/`, which `.gitignore` keeps out of git.
A crashing input, once fixed, goes in `regressions/<target>/` (empty until the first), which `just test` replays.
