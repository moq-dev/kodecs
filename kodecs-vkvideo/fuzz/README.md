# Fuzzing kodecs-vkvideo

Coverage-guided fuzzing of what the crate reads but did not write: the parameter sets a driver
returns, which it may have rewritten, Annex B decode streams and the planes of a caller's NV12 frame (`vkvideo`).

Run from the workspace root.

```bash
nix develop --command just fuzz vkvideo
```

Extra arguments pass through to libFuzzer, so `just fuzz vkvideo -- -max_total_time=300`
bounds a run, and `just fuzz --minimize vkvideo` shrinks the corpus instead. The Fuzz
workflow runs each target for five minutes nightly.

The target body is in kodecs-vkvideo's `fuzz` module (`src/fuzz.rs`), so `just test` replays it
on the pinned stable toolchain. `just fuzz` regenerates `seeds/` from
`kodecs_vkvideo::fuzz::seeds()` before each run.

## What the target asserts

The first input byte picks one of:

- Raw H.264 or H.265 parameter sets are accepted or refused without a panic.
- Parameter sets of another valid stream are accepted exactly when it shows the same picture
  size, whatever size it is coded at.
- An NV12 frame of any strides and plane lengths is refused exactly when a sample lies past its
  plane, and otherwise copies, padded to the coded size, as a naive model of the copy does.

- On Unix, the decode cases feed length-prefixed Annex B access units through the mock
  driver, alternating distinct and coincident output, injecting driver errors, and
  checking slot separation, fence lifetimes, unique output tags and the readback bytes.
  Each seed submits a cropped IDR and two dependent pictures.

## When something fails

Fix the bug, then commit the input under `regressions/vkvideo/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
