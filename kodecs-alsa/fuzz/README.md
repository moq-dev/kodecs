# Fuzzing kodecs-alsa

Coverage-guided fuzzing of the safe wrappers (`alsa_pcm`): opening, negotiating and driving a
PCM stream, enumerating devices, and freeing it all whichever call fails, on the mock driver
in `src/mock.rs`, so no libasound or sound card is needed.

Run from the workspace root.

```bash
nix develop --command just fuzz alsa_pcm
```

Extra arguments pass through to libFuzzer, so `just fuzz alsa_pcm -- -max_total_time=300`
bounds a run, and `just fuzz --minimize alsa_pcm` shrinks the corpus instead. The Fuzz
workflow finds the target through `.github/fuzz-targets.sh` and runs it nightly.

## How it fits together

The target body is not in `fuzz_targets/`; it is in kodecs-alsa's `fuzz` module
(`src/fuzz.rs`), so `just test` and `just miri kodecs-alsa` replay it. `just fuzz` writes
`kodecs_alsa::fuzz::SEEDS` to `seeds/` before each run.

The first input byte picks the stream: bits 0-2 the sample type, bit 3 capture rather than
playback, bit 4 nonblocking, and bit 5 whether to enumerate devices first. The next two arm a
driver call: how many calls ahead (0 for none), and whether it fails, returns null, or reports a
wrong value. The rest is a list of operations, each an opcode in the low four bits and its
argument, if it takes one: first on the configuration, until opcode 15 installs it, then on the
stream. Opcode 14 arms another driver call in both.

## What the target asserts

- The driver only gets objects it handed out and that are still alive, of the right type, filled
  or installed before use, and every one is freed exactly once by the end.
- A write hands the driver exactly the frames it reports, from the start of the slice, and a read
  fills exactly those and leaves the rest of the slice alone.
- A partial frame is refused, and only that is refused as one.
- Every error carries a positive errno.
- Poll events and audio timestamp clocks come back as they went in.

A driver that misreports the channel count of a layout it accepted is out of scope: the wrappers
have to trust the library about the memory it reads.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
