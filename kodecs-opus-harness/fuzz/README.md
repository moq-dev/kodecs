# Fuzzing kodecs-opus against C libopus

Coverage-guided differential fuzzing of the Opus decoder: every input decodes through
kodecs-opus and C libopus 1.3.1, the release it transpiles, and any difference in a result or
in a sample's bits is a finding. Packets come from the network, so the decoder is the side
that faces hostile input.

```bash
nix develop --command just fuzz opus_decode
```

`just fuzz` runs `just fetch` first, for the C libopus sources the harness builds.
Extra arguments pass through to libFuzzer, so `just fuzz opus_decode -- -max_total_time=300`
bounds a run, and `just fuzz --minimize opus_decode` shrinks the corpus instead. The Fuzz
workflow runs it nightly for five minutes.

## How it fits together

The target body is kodecs-opus-harness's `fuzz::decode` (`src/fuzz.rs`), so `just test`
replays it on the pinned stable toolchain. `just fuzz` regenerates `seeds/` from
`fuzz::seeds()` before each run: the harness's reference streams, framed as the target reads
them.

The first input byte picks the channel layout (moq-audio's family 0 and 1 layouts, plus two
others), the output rate, and the gain. Each packet after it is a little-endian 16-bit length
and that many bytes; a zero length is a lost packet, concealed with the last packet's
duration as moq-audio does.

## When something fails

Fix the bug, then commit the input under `regressions/opus_decode/`, which
`fuzz::tests::regressions` replays as part of the normal test suite.
