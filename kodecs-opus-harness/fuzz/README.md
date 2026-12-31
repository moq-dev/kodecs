# Fuzzing kodecs-opus against C libopus

Coverage-guided differential fuzzing of kodecs-opus against C libopus 1.6.1, the release it
ports. Two targets:

- `opus_decode`: hostile packets, losses, in-band FEC recovery (of gaps shorter than the packet too,
  against C's single-stream decoder), resets, and gain changes decode through both
  (interleaving float and signed 16-bit PCM); any difference in a result, a sample's bits,
  a final range, or what the `packet` module reads is a finding. Packets come from the network, so the decoder is the side
  that faces hostile input. Oversized losses and empty packets would advance
  libopus, so the harness checks only the Rust rejection for those requests.
- `opus_encode`: synthetic or raw PCM (both float and signed 16-bit) at every rate, mono
  and stereo, finite or not, at every frame duration and invalid ones, into buffers large and tiny, with
  bitrate, signal, DTX, in-band FEC, loss estimates, and resets mid-stream, encodes through both; any difference in
  a result, a packet byte, a final range, or a getter is a finding, as is a packet the
  decoders fail on or decode differently.

```bash
nix develop --command just fuzz opus_decode
nix develop --command just fuzz opus_encode
```

`just fuzz` runs `just fetch` first, for the C libopus sources the harness builds.
Extra arguments pass through to libFuzzer, so `just fuzz opus_decode -- -max_total_time=300`
bounds a run, and `just fuzz --minimize opus_decode` shrinks the corpus instead. The Fuzz
workflow runs each target for five minutes nightly, caches the corpus after each run,
minimizes it weekly and on manual runs, and uploads failure inputs as workflow artifacts.

## How it fits together

The target bodies are kodecs-opus-harness's `fuzz::decode` and `fuzz::encode`
(`src/fuzz.rs`), so `just test` replays them on the pinned stable toolchain. Their docs give
each input format: a header picking the layout, rate, and gain (decode) or the encoder's
settings (encode), then op records. `just fuzz` regenerates `seeds/` from `fuzz::seeds()`
before each run: the harness's reference streams and their settings, framed as each target
reads them.

`opus_encode` steps around the two divergences from 1.6.1 kodecs-opus keeps on purpose. It never
lets 1.6.1 latch mono (`tests/encode_mono_latch.rs`), and after a frame of infinite energy, whose
packet it only decodes, it starts both encoders over (`tests/encode_energy_latch.rs`).

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::tests::regressions` replays as part of the normal test suite.
