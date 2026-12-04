# kodecs-h264-reference

OpenH264 (upstream's build from Nix, loaded from the `.#reference` shell's `KODECS_OPENH264`) and FFmpeg's
libavcodec as reference H.264 decoders for kodecs-h264, behind
[`kodecs-h264-harness`](../kodecs-h264-harness)'s `Decoder` trait.
Unpublished, and outside the workspace's default members, so `just ci` never runs them;
`just reference` lints and tests this crate, and the nightly runs it.

- `tests/conformance.rs` checks both against every conformance stream, each with the exact
  list of streams it fails, so one that starts passing fails the test too.
- `fuzz/`'s `differential` target feeds the same bytes to kodecs-h264's decoder and to
  FFmpeg failing on every error it detects, and fails where the stream keeps to the tools
  kodecs-h264 decodes, both decode it, and kodecs-h264's pictures differ; on any stream it
  still fails on a kodecs-h264 panic. Its body is `fuzz::differential`; `tests/differential.rs`
  replays its checked-in corpus.
- `tests/clips.rs` checks that every real-world capture the benches decode is in kodecs-h264's
  scope and decodes in FFmpeg, and checks OpenH264 against FFmpeg on each, with the exact list
  of captures OpenH264 decodes wrong.
- `benches/decode.rs` times each decoder over the same streams, a few conformance streams and
  every capture, with
  [swole](https://github.com/kixel-ai/swole), recording each picture's latency from its last
  input byte: `just bench -- -p kodecs-h264-reference`.
