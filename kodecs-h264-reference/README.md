# kodecs-h264-reference

OpenH264 (upstream's build from Nix, loaded from the `.#reference` shell's `KODECS_OPENH264`) and FFmpeg's
libavcodec as reference H.264 decoders for kodecs-h264, behind
[`kodecs-h264-harness`](../kodecs-h264-harness)'s `Decoder` trait, and x264 and OpenH264 as
reference encoders behind its `Encoder` trait, with libvmaf to score them. x264 and libvmaf are
nixpkgs' builds, bound with bindgen and linked from the `.#reference` shell.
FFmpeg is also the reference HEVC parser and decoder for kodecs-h265.

This unpublished crate sits outside the workspace's default members. `just reference`
lints and tests it. On Linux, `just ci` and so the merge queue run that when a codec it compares
changes, and Nightly runs it every day. `just check` only lints it, in the `.#reference-build`
shell, which leaves out OpenH264.

- `tests/conformance.rs` checks both H.264 reference decoders against every conformance stream, each with the exact
  list of streams it fails, so one that starts passing fails the test too. Its `ffmpeg` test
  checks kodecs-h264-harness's `order.txt`, which `examples/order.rs` writes.
- `fuzz/`'s `differential` target feeds the same bytes to kodecs-h264's decoder and to
  FFmpeg failing on every error it detects, and fails where the stream keeps to the tools
  kodecs-h264 decodes, both decode it, and kodecs-h264's pictures differ; on any stream it
  still fails on a kodecs-h264 panic. Its body is `fuzz::differential`; `tests/differential.rs`
  replays its checked-in corpus.
- `h265_differential` compares selected picture properties that kodecs-h265 and FFmpeg
  derive from parameter sets and independent slice segment headers.
  `tests/h265_differential.rs` replays its corpus.
- `tests/h265_decode.rs` decodes every version 1 stream of ITU-T H.265.1 in
  [`inputs/h265-conformance.txt`](../inputs/h265-conformance.txt) with kodecs-h265. Those of the Main
  profile must decode to the MD5 in their archive, and output the same pictures in the same order as FFmpeg,
  but for the exact list of streams that FFmpeg decodes to another MD5. Those of Main 10 must be refused.
  `h265_decode_differential` fuzzes the comparison with FFmpeg, `h265_decode::compare`.
- `benches/h265_decode.rs` times kodecs-h265's decoder and FFmpeg's over a few of those:
  `just fetch inputs/h265-conformance.txt`, then
  `just bench -- -p kodecs-h264-reference --features h265-bench --bench h265_decode`.
- `tests/clips.rs` checks that every benchmark capture is in kodecs-h264's scope and that
  kodecs-h264 produces the same pictures in the same order as FFmpeg. It also compares
  OpenH264 with FFmpeg and checks the exact list of captures OpenH264 decodes incorrectly.
- `benches/decode.rs` times the reference decoders (OpenH264 and FFmpeg) over the same streams
  as `kodecs-h264-harness/benches/decode.rs`, a few conformance streams and every capture, with
  [swole](https://github.com/kixel-ai/swole), recording each picture's latency from its last
  input byte: `just bench -- -p kodecs-h264-reference --bench decode`.
- `tests/encode.rs` encodes every raw source with x264 (each preset, Constrained Baseline and its
  own High tools, threads by frame and sliced), OpenH264 (one thread, and a slice each on four),
  both with every picture intra at a fixed QP, and kodecs-h264 in all three profiles (intra and P, at the ends of the QP
  ladder, and at QP 0, where `I_PCM` codes what overflows; and `kodecs_rate`, both bitrate modes on
  the camera and screen sources, printing each one's achieved bitrate and PSNR with
  `--nocapture`). Every encode must be in kodecs-h264's
  scope. The test checks that FFmpeg, OpenH264, and kodecs-h264 decode each stream bit for bit to
  the encoder's reconstruction or, for OpenH264's encodes, to FFmpeg's pictures.
- `lineup` names what the encoder benchmarks compare, at matched settings: live
  (`lineup::Mode::Live`), x264 at `ultrafast`, `veryfast`, and `medium`, tuned `zerolatency`, and
  OpenH264 at a bitrate ladder per source. Both P pictures (`Mode::LiveQp`) and all-intra
  (`Mode::Intra`) compare those encoders plus Constrained Baseline x264 `medium` and
  kodecs-h264 in all three profiles on one thread at QPs 22, 27, 32, and 37. Both x264 and OpenH264 disable
  automatic scene cuts so each P curve uses one initial IDR, even across slide changes.
- `benches/encode.rs` times each on the 1080p sources, live on one thread and on every core, and
  both fixed-QP modes on one thread, recording each frame's latency to its first and last encoded byte:
  `just bench -- -p kodecs-h264-reference --features encode-bench --bench encode`, after one
  `just fetch` (or `just reference`) for the raw sources, which `just bench` leaves out. Its
  `encode-bench` feature keeps it out of `--benches`, and so out of Nightly, which tracks decoder
  speed and latency only. Separate `-variable-6000k-<N>ref` cases time each kodecs-h264 profile
  at 6 Mbit/s with one and four references on 1, 2, 4 and 8 threads. They request an IDR halfway
  through and use the encoder's one-second rate buffer.
- `examples/compression.rs` prints each one's BD-rate against x264 `medium`, by PSNR, SSIM, and
  VMAF, on every source in all three modes. `just compression live-qp camera` selects the
  fixed-QP P curves for the camera sources. It is deterministic per build, and
  swole would redo its encodes in every pass, so it stays out of the benches.
  `just compression speed` instead prints kodecs-h264's own time a picture, bitrate, and PSNR in
  each profile at live bitrates.
  `just compression variable [source]` sweeps `Rate::Variable` from 5 to 14 Mbit/s on 1080p
  sources and scales the ladder by picture area on 720p sources. Each profile runs with one
  and four references, reported as `refs` in the tables and `max_num_ref_frames` in JSON.
