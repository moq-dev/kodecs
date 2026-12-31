# Fuzzing kodecs-mediacodec

The `mediacodec` target feeds the host-testable half of the crate what a device could.
The first byte picks one of four parts:

- An input layout, checking that `fill_nv12` writes every byte it says it does and that
  the picture reads back unchanged.
- An image's size, crop, and planes, checking `visible` and `read_i420` against a
  sample-by-sample copy.
- Outputs dropped and reordered, checking that each gets its own frame's timestamp and
  that the queue stays bounded.
- Config buffers and access units, checking that each keyframe carries its parameter
  sets and that nothing else in it changed.

```bash
nix develop --command just fuzz mediacodec -- -max_total_time=300
```

Its body is `kodecs_mediacodec::fuzz::mediacodec`, which the crate's tests also run over
seeded inputs, under Miri too.
