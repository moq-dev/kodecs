#![doc = include_str!("../README.md")]
//! Rattle proves the MIR kernels are total, memory-safe, and free of panics.
//! The synthetic-RIR harness checks echo cancellation, noise suppression, gain
//! control, limiting, delay changes, clock drift, and allocation behavior.
//! Perceptual quality and downstream integration are reported by the repository's
//! evaluation quest. The `mir2rs` generated runtime is private to this crate,
//! with this safe Rust shell validating frames and exposing the public API.
#![warn(missing_docs)]
#![expect(
	clippy::allow_attributes,
	clippy::allow_attributes_without_reason,
	reason = "mir2rs generates its own lint attributes"
)]

include!(concat!(env!("OUT_DIR"), "/generated/private.rs"));

mod dsp;
pub use dsp::{
	Agc2, AudioProcessor, BandSplitter, BandsMut, Channels, Config, Error, FrameRate, Limiter, NoiseSuppressor,
	RenderConfig, Resampler, Stream, Telemetry,
};

/// Replay one generated MIR parity case. This is hidden from the API docs and is
/// used by the package's native and WebAssembly parity harness.
#[doc(hidden)]
pub fn replay_mir_case(name: &str, input: &[u8]) -> Option<u64> {
	match name {
		"quantum" => Some(api::quantum(input)),
		"echo" => Some(api::echo(input)),
		"voice" => Some(api::voice(input)),
		_ => None,
	}
}

#[cfg(test)]
mod test;
