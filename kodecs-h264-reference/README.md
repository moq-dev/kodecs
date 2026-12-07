# kodecs-h264-reference

OpenH264 (upstream's build from Nix, loaded from the `.#reference` shell's `KODECS_OPENH264`) and FFmpeg's
libavcodec as reference H.264 decoders for kodecs-h264, behind
[`kodecs-h264-harness`](../kodecs-h264-harness)'s `Decoder` trait, and x264 and OpenH264 as
reference encoders behind its `Encoder` trait, with libvmaf to score them. x264 and libvmaf are
nixpkgs' builds, bound with bindgen and linked from the `.#reference` shell.
Unpublished, and outside the workspace's default members, so `just ci` only compiles it, on Linux
in the `.#reference-build` shell, which leaves out OpenH264; `just reference` lints and tests this
crate, and the nightly runs it.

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
- `tests/encode.rs` encodes every raw source with x264 (each preset, Constrained Baseline and its
  own High tools, threads by frame and sliced) and OpenH264 (one thread, and a slice each on four),
  and checks that FFmpeg, OpenH264, and, on streams within its tools (`in_scope`), kodecs-h264
  decode each
  stream bit for bit to x264's reconstruction, or, as OpenH264 exposes none, to FFmpeg's pictures.
  This is the check kodecs-h264's encoder will get, proven first on encoders known to be right.
- `lineup` names what the encoder benchmarks compare: x264 at `ultrafast`, `veryfast`, and
  `medium`, tuned `zerolatency`, and OpenH264, at matched settings and a bitrate ladder per source.
- `benches/encode.rs` times each on the 1080p sources, on one thread and on every core, recording
  each frame's latency to its first and last encoded byte:
  `just bench -- -p kodecs-h264-reference --features encode-bench --bench encode`, after one
  `just fetch` (or `just reference`) for the raw sources, which `just bench` leaves out. Its
  `encode-bench` feature keeps it out of `--benches`, and so out of Nightly, until kodecs-h264
  encodes.
- `examples/compression.rs` prints each one's BD-rate against x264 `medium`, by PSNR, SSIM, and
  VMAF, on every source: `just compression`. It is deterministic per build, and swole would redo
  its encodes in every pass, so it stays out of the benches.
