#![warn(missing_docs)]

//! OpenH264 and FFmpeg as reference H.264 decoders for kodecs-h264, behind
//! `kodecs_h264_harness::Decoder`, and x264 and OpenH264 as reference encoders, behind
//! `kodecs_h264_harness::Encoder`, with libvmaf to score them.
//!
//! `tests/conformance.rs` checks each decoder against the conformance streams, [`fuzz`] feeds the
//! same bytes to a candidate and to FFmpeg, and `benches/decode.rs` times them. [`h265`] checks
//! kodecs-h265's parameter set and slice header parsing against FFmpeg's, [`h265_intra`] its
//! coding tree units, intra prediction and residuals, and [`h265_inter`] its inter prediction and
//! decoded picture buffer.
//! `tests/encode.rs` checks every encoder's streams against its reconstruction in every decoder,
//! `benches/encode.rs` measures their latency and speed, and `examples/compression.rs` their
//! BD-rates, each over the [`lineup`]. The crate sits outside
//! the workspace's default members, as it loads OpenH264 and links libavcodec, x264, and libvmaf;
//! `just reference` checks and tests it, as `just ci` does on Linux when a codec it compares changes.

pub mod ffmpeg;
pub mod fuzz;
pub mod h265;
pub mod h265_inter;
pub mod h265_intra;
pub mod lineup;
pub mod openh264;
mod sys;
pub mod vmaf;
pub mod x264;
