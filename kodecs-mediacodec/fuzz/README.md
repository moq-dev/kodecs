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

Run from the workspace root.

```bash
nix develop --command just fuzz mediacodec
```

Extra arguments pass through to libFuzzer, so `just fuzz mediacodec -- -max_total_time=300`
bounds a run, and `just fuzz --minimize mediacodec` shrinks the corpus instead. The Fuzz
workflow runs each target for five minutes nightly.

The target body is in kodecs-mediacodec's `fuzz` module (`src/fuzz.rs`), so `just test` replays it
on the pinned stable toolchain, and under Miri. `just fuzz` regenerates `seeds/` from
`kodecs_mediacodec::fuzz::seeds()` before each run.

## When something fails

Fix the bug, then commit the input under `regressions/mediacodec/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
