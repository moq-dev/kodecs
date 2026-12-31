# Fuzzing kodecs-v4l

Coverage-guided fuzzing of what a V4L2 driver answers: the buffers it grants, the
planes, lengths, and mmap offsets it gives them, the buffers and byte counts it hands
back, its formats and rectangles, and which calls fail (`v4l_driver`).

Run from the workspace root.

```bash
nix develop --command just fuzz v4l_driver
```

Extra arguments pass through to libFuzzer, so `just fuzz v4l_driver -- -max_total_time=300`
bounds a run, and `just fuzz --minimize v4l_driver` shrinks the corpus instead. The Fuzz
workflow runs each target for five minutes nightly, caches the corpus after each run,
minimizes it weekly and on manual runs, and uploads failure inputs as workflow artifacts.

## How it fits together

The target body is not in `fuzz_targets/`; it is in kodecs-v4l's `fuzz` module
(`src/fuzz.rs`), so `just test` replays it on the pinned stable toolchain and `just miri`
under Miri. No device is involved: a fake driver answers each ioctl, mmap, and poll from
the input, and maps anonymous memory for its buffers.

`just fuzz` regenerates `seeds/` from `kodecs_v4l::fuzz::seeds()` before each run, then
passes `corpus/<target>/` first (libFuzzer writes what it discovers to the first
directory) and `seeds/<target>/` second, so the generated seeds stay read-only. In the
seeds the driver behaves.

The first input byte picks what runs: a decoder's format and its `Layout`, one buffer
queue (`Arena`) called in the order the input picks, a camera's `Stream`, or a decoder's
`Capture` queue. The rest is read in order by the driver's answers and those picks. Once
it runs out, every call fails with `ENODEV`.

## What the target asserts

- The crate and the driver agree after every call on which buffers the driver holds and
  whether the queue is streaming.
- No buffer is queued twice, or with lengths other than those mapped, and a buffer the
  driver doesn't hold is never taken back.
- A slice of a plane exists only while the driver doesn't hold the buffer, and spans
  exactly what was mapped or what the driver said it wrote.
- Each plane is mapped as described, and unmapped exactly once, before the driver is
  asked to free the buffers.
- A layout's rows fit their strides, its components overlap nowhere, and a crop moves
  each by whole samples.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
