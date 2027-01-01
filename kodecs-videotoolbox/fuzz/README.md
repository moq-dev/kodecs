# Fuzzing kodecs-videotoolbox

Coverage-guided fuzzing of the crate's portable half: splitting Annex B access units,
collecting and reading parameter sets, converting length-prefixed samples, and the
decoder's sequence, reorder and leading-picture state. A scripted session stands in for
VideoToolbox, so it runs on Linux without hardware.

Run from the workspace root.

```bash
nix develop --command just fuzz videotoolbox_stream
```

Extra arguments pass through to libFuzzer, so `just fuzz videotoolbox_stream -- -max_total_time=300`
bounds a run, and `just fuzz --minimize videotoolbox_stream` shrinks the corpus instead. The
Fuzz workflow finds the target through `.github/fuzz-targets.sh` and runs it nightly.

## How it fits together

The target body is not in `fuzz_targets/`; it is in kodecs-videotoolbox's `fuzz` module
(`src/fuzz.rs`), so `just test` replays it on the pinned stable toolchain. `just fuzz`
regenerates `seeds/` from `kodecs_videotoolbox::fuzz::seeds()` before each run.

The first input byte picks the codec, whether the decoder holds pictures back, and the
length-prefix size. The rest is a list of submissions: an unsigned timestamp byte, a
two-byte length, and that many bytes.

## What the target asserts

- A unit that parses converts back from its sample to one that parses the same.
- H.265 is split exactly as the H.264 splitter and a strict header parser would split it,
  so no damaged unit is skipped.
- The SPS never declares a reorder depth over 16.
- Every picture the session decodes is returned exactly once, whichever errors surround
  it, and the decoder never holds more than 16.
- Every session starts with a random access picture.

## When something fails

Fix the bug, then commit the input under `regressions/videotoolbox_stream/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
