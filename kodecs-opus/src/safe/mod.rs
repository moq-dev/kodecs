//! Scalar, non-ML Opus core, ported from libopus 1.6.1.
#![forbid(unsafe_code)]
#![allow(
	dead_code,
	reason = "the staged core gains codec callers as the CELT and SILK ports land"
)]

pub(crate) mod celt;
mod config;
mod error;
pub(crate) mod math;
pub mod packet;
pub(crate) mod range;
mod silk;
pub mod silk_only;

pub use error::Error;
