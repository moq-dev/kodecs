//! Bindings for the [NVIDIA Video Codec SDK](https://developer.nvidia.com/video-codec-sdk).
//!
//! - [`encode::Encoder`] and [`decode::Decoder`] are safe, and exchange pictures as
//!   [`cuda::Buffer`]s, which stay on the GPU.
//!
//! The raw driver bindings are private and loaded only by the safe wrappers.
//!
//! Start with [`cuda::open`], which fails on a host without the driver.
//!
//! # Encoding
//!
//! [`encode::Encoder`] takes a [`cuda::Buffer`] and returns its bytes as H.264, H.265, or AV1. These
//! bindings target NVENC API 12.1. NVIDIA's
//! [programming guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html)
//! describes the Video Codec SDK 13.0 C API.
//!
//! # Decoding
//!
//! [`decode::Decoder`] takes H.264, H.265, and AV1 access units and returns [`cuda::Buffer`]s, which
//! stay on the GPU until [`cuda::Buffer::download`] copies one out.

#![warn(missing_docs)]
#![warn(unnameable_types)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod cuda;
mod cuvid;
pub mod decode;
pub mod encode;
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
mod loader;
mod result;
mod sys;

pub use loader::LoadError;
pub use result::{EncodeError, ErrorKind};
