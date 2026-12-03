//! Scalar, non-ML Opus core, ported from libopus 1.6.1.
#![forbid(unsafe_code)]

mod celt;
mod config;
mod decoder;
mod error;
pub(crate) mod math;
mod multistream;
pub mod packet;
pub(crate) mod range;
mod silk;
mod soft_clip;

pub use error::Error;
pub use multistream::{Decoder, Mapping};
