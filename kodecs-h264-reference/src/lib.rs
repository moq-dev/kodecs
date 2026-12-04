#![warn(missing_docs)]

//! OpenH264 and FFmpeg as reference H.264 decoders for kodecs-h264, behind
//! `kodecs_h264_harness::Decoder`.
//!
//! `tests/conformance.rs` checks each against the conformance streams, [`fuzz`] feeds the same
//! bytes to a candidate and to FFmpeg, and `benches/decode.rs` times them. The crate sits outside
//! the workspace's default members, so `just ci` never loads OpenH264 or binds libavcodec;
//! `just reference` checks and tests it.

pub mod ffmpeg;
pub mod fuzz;
pub mod openh264;
