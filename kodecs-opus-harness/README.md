# kodecs-opus-harness

Checks kodecs-opus against scalar C libopus 1.6.1 bit for bit. This harness is unpublished.

The same `Decode` and `Encode` traits drive the Rust port and both C builds.
[CANDIDATES.md](CANDIDATES.md) records the comparison that led to the safe Rust port.

## What it checks

The differential suites compare samples, packets, and final ranges (`OPUS_GET_FINAL_RANGE`)
exactly. The benchmarks also run the SIMD build of C libopus and
[opurs](https://crates.io/crates/opurs) 0.1.0, another Rust port.

`just test` runs:

- `tests/fec.rs` compares all three in-band FEC policies, loss thresholds, resets,
  encoded bytes, decoded PCM, and final ranges. It recovers alternating and burst losses
  in float and signed PCM, including mixed multistream packets, a mode switch, DTX, the
  `Audio` application, and carriers without redundancy. Gaps shorter than a carrier of up to
  120 ms match C's single-stream decoder, and fail alike in multistream.
- `tests/decode.rs` checks mono and stereo streams plus 5.1 and 7.1 streams that only C
  libopus encodes here. The cases cover SILK, hybrid, CELT, DTX, and packets of 2.5, 10,
  20, 40, and 60 ms. The test compares samples at every output rate,
  through isolated, burst, long, and leading losses, across a reset, and with negative,
  positive, and extreme output gains. On the clean stream each packet's final range must
  match the encoder's.
- `tests/decode_edges.rs`: invalid rates, mappings, buffers, and packets fail alike;
  concealment past 120 ms matches; every self-delimited framing of a multistream packet's
  first stream parses alike; and truncated, corrupted, duration-mismatched, and random 5.1 and
  7.1 packets decode alike, silent channels included, at 8, 16, and 48 kHz.
- `tests/encode.rs` checks moq-audio's mono and stereo settings. kodecs-opus must produce the
  same packets and final ranges as scalar C libopus 1.6.1.
- `tests/encode_controls.rs`: bitrate, signal, and DTX changes mid-stream, invalid bitrates
  among them, code the same packets with the same `OPUS_GET_BITRATE`, `OPUS_GET_IN_DTX`, and
  `OPUS_GET_LOOKAHEAD`; pure tones, impulses, noise, a DC offset, and hard-panned and
  phase-inverted stereo encode and decode alike; and invalid rates, channel counts, bitrates,
  frame sizes, and packet buffers fail alike.
- `tests/encode_mono_latch.rs`: one of kodecs-opus's two intentional encoder divergences:
  unlike kodecs-opus, 1.6.1 latches stereo to mono for good after a multi-frame packet starts
  the delayed switch, so a stereo stream whose bitrate drops and recovers matches 1.6.1 until
  the recovery, then codes stereo where 1.6.1 stays mono.
- `tests/encode_energy_latch.rs`: the other: one frame of infinite energy (infinite samples,
  or `f32::MAX`) latches 1.6.1's activity detection to inactive until a reset, so quiet input
  goes to DTX for good, where kodecs-opus keeps its DTX pattern. Such frames still match 1.6.1
  in CELT-only streams without DTX, and negative zero and subnormal input match in every mode.
- `tests/encode_random.rs`: random rates, channels, frame durations, bitrates, tunings, packet
  buffers, gains, and resets encode into the same packets as C libopus 1.6.1, or fail alike,
  with 1.6.1's mono latch undone before each packet.
- `tests/i16.rs` checks signed 16-bit PCM. It covers RFC 8251 vectors, channel mapping,
  clipping across loss and reset, every supported encoder rate and duration, and switching
  between integer and float PCM.
- `tests/vectors.rs` checks all 12 RFC 8251 vectors in mono and stereo. Both decoders must
  match the recorded final ranges, and their float samples must match bit for bit. When the
  16-bit outputs differ, `opus_compare` also checks the Rust output against the RFC references.
  The `report` example runs that comparison for every vector.
- `libopus::packet_tests`: public packet helpers match libopus 1.6.1 on frame sizes and duration.
- `tests/random.rs`: random packets and losses decode alike in both, at every output rate and
  with mono or stereo output.
- `fuzz::tests`: the committed fuzz regressions and seeds of both fuzz targets, `opus_decode`
  and `opus_encode`, replay alike in both.

- `tests/opurs.rs`: the benchmarks' opurs decodes to within float rounding of kodecs-opus and
  encodes as many bytes, so its settings are kodecs-opus's.
- `examples/parity.rs`: SILK, DTX, hybrid, and CELT streams code to the digests recorded here, in
  float and signed PCM and through isolated losses, from kodecs-opus and C libopus alike.

The streams are generated speech and music (`src/stream.rs`), encoded by C libopus 1.6.1, so
the tests need no recorded audio.

## The rest

```bash
cargo run --release -p kodecs-opus-harness --example report  # kodecs-opus against C libopus 1.6.1
cargo bench -p kodecs-opus-harness --bench opus              # swole benchmarks, decode and encode
./kodecs-opus-harness/parity.sh                              # the parity digests, native and WebAssembly
nix develop .#bench --command ./kodecs-opus-harness/wasm-bench.sh  # WebAssembly size and speed
just fuzz opus_decode                                        # kodecs-opus's decoder against C 1.6.1
just fuzz opus_encode                                        # kodecs-opus's encoder against C 1.6.1
```

The benchmarks are swole `#[bench]` targets, one case per implementation and stream, each a
whole stream per call: every mode, mono and stereo, DTX, `Signal::Auto`, and 2.5 to 60 ms
frames, decoded clean, through burst losses, and resampled to 8, 12, 16, and 24 kHz; `swole sim`
counts their instructions. `decode_i16` and `encode_i16` run a few of the streams through the
signed 16-bit entry points. `libopus-1.6.1` is the scalar reference kodecs-opus matches;
`libopus-1.6.1-simd` is the same release as it ships, the bar for kodecs-opus's speed.
`opurs-simd` is opurs as it ships, without its neural features, and `opurs-scalar` the same
without its SIMD kernels, which its unstable `__internals` feature turns off. Each of
kodecs-opus's kernels alone is `kodecs-opus`'s own `kernels` bench
(`just bench -- -p kodecs-opus --bench kernels`).

`parity.sh` runs `examples/parity.rs` natively and in scalar and
`+simd128` WebAssembly under Node (`--wasm-only` skips the native run; `just wasm-parity` runs the WebAssembly checks in `just ci`). `wasm-bench.sh` prints the Brotli size of
`examples/wasm_bench.rs`, an encoder and a decoder, after `wasm-opt -Oz`, and its median time per
second of audio under Node, for both builds. On `wasm32-unknown-unknown` the harness leaves out C
libopus.

## C libopus

`build.rs` builds C libopus 1.6.1 and its `opus_compare` from the official tarball with the
`cc` crate, the same way on every OS: without SIMD or runtime CPU detection, as kodecs-opus
runs, and without floating-point contraction, which Rust never does. It builds
1.6.1 a second time as plain `./configure` does, with SIMD intrinsics (x86-64's SSE4.1 and
AVX2 chosen at runtime, AArch64's NEON) and the compiler's own contraction, on x86-64 and on
AArch64 Linux, Apple platforms, and Windows with MSVC. Other targets build only the scalar
library. The harness loads the shared libraries at runtime so they can share a process.

The libopus tarball and RFC 8251's vectors are pinned by SHA-256 in [`/inputs/opus.txt`](../inputs/opus.txt).
`just fetch` unpacks them into
`${XDG_CACHE_HOME:-~/.cache}/kodecs` (`just check`, `just test`, and `just fuzz` fetch the inputs they need first); run it before a bare `cargo` command. Without them the
build or the tests fail.
