# [M] A harness checks every frame bit for bit and benchmarks decoding against OpenH264 and ffmpeg

## Goal

`just test` decodes the ITU-T H.264.1 conformance streams in the
[root goal's](/quest/m1/kodecs-h264/README.md) scope and fails on the first frame that
differs from the stream's reference output. A fuzz target feeds the same
bytes to kodecs-h264 and a reference decoder and fails on a panic, or on any
output difference on streams the reference decodes cleanly. `just bench`
reports decode speed and latency against OpenH264's decoder and ffmpeg's
`h264` on the same streams, and fails when kodecs-h264 regresses against its own last
run.

Before the decoder exists, the harness proves itself by running OpenH264
through it.

## Plan

- H.264 decoding is deterministic: every conforming decoder outputs the same
  pixels, so a conformance stream's reference YUV (or its MD5) is the oracle.
  Fetch the streams by URL and sha256 instead of committing them; a stream
  that is missing or has a different sha256 fails the run.
- For the differential fuzz, decoders may legitimately differ on corrupt
  streams, where error concealment is unspecified. Compare output only where
  the reference decodes without error; otherwise require only that kodecs-h264
  returns an error or frames without panicking, within its work bound.
- Benchmark clips: the conformance streams. Real camera and screen captures
  follow in [clips](/quest/m1/kodecs-h264/clips.md), once this lands.
- Measure latency as well as throughput: per frame, the time from its last
  input byte to its decoded picture, which frame threading and output
  reordering inflate.
- Single core first, as CPU time. Use executed-instruction counts (stable
  across runs) as the regression signal and wall time as the reported
  number. Measure run-to-run noise before deciding what counts as a
  regression; set no threshold up front.
- Recommended: call OpenH264 and ffmpeg in process (the `openh264` crate,
  and libavcodec through a binding) rather than by subprocess, so process
  startup doesn't skew the numbers. Linking LGPL ffmpeg into the benchmark
  binary is fine; kodecs-h264's library never depends on it.
- Fuzzing runs locally and asynchronously, not in `just ci`: CI runs only the
  checked-in corpus as tests.

## Related

- [Nightly benches](/quest/m1/bench-nightly.md) - runs every bench target against the previous night's tree, which `just bench`'s own-regression check can reuse instead of a second mechanism
