# Fuzzing kodecs-mediafoundation

Coverage-guided fuzzing of every decision a stream or driver can influence, none of which needs
Windows (`mediafoundation_policy`).

Run from the workspace root.

```bash
nix develop --command just fuzz mediafoundation_policy
```

Extra arguments pass through to libFuzzer, so `just fuzz mediafoundation_policy -- -max_total_time=300`
bounds a run, and `just fuzz --minimize mediafoundation_policy` shrinks the corpus instead. The Fuzz
workflow runs each target for five minutes nightly.

The target body is in kodecs-mediafoundation's `fuzz` module (`src/fuzz.rs`), so `just test` replays it
on the pinned stable toolchain. `just fuzz` regenerates `seeds/` from
`kodecs_mediafoundation::fuzz::seeds()` before each run.

## What the target asserts

Each input goes through all of:

- An access unit of either codec keeps its keyframe flag whatever zeros surround it and whatever
  valid units follow. An H.265 one is read exactly as the H.264 splitter and a strict header parser
  would read it, so no damaged unit is skipped.
- A decoder's crop stays inside its coded picture, and packing that picture copies every visible
  sample from the right place.
- A bitrate change keeps the mean at or below the peak at every step, and a refused one restores
  what was there.
- Timestamps pair with their own pictures, as in a plain list, whatever the encoder drops.

## When something fails

Fix the bug, then commit the input under `regressions/mediafoundation_policy/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
