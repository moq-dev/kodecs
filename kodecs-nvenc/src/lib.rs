//! Bindings for the [NVIDIA Video Codec SDK](https://developer.nvidia.com/video-codec-sdk).
//!
//! The raw bindings can be found in [`sys`].
//! Parts of the API have been wrapped in [`safe`].
//!
//! ---
//!
//! # Encoding
//!
//! These bindings target NVENC API 12.1. NVIDIA's
//! [programming guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html)
//! describes the Video Codec SDK 13.0 C API.
//!
//! The main entrypoint for the encoder API is the [`Encoder`] type.
//!
//! Usage follows this structure:
//! 1. On Linux, call [`Encoder::load`] to check driver support before creating a CUDA context.
//! 2. Open the encoder with [`Encoder::initialize_with_cuda`], then configure it and call
//!    [`Encoder::start_session`] to begin a [`Session`].
//! 3. Allocate input [`Buffer`]s or map [`RegisteredResource`]s, and allocate output [`Bitstream`]s.
//! 4. Submit frames with [`Session::encode_picture`] and use [`Submission::finish`] to get the
//!    encoded bytes and picture type and recover the buffers.
//!
//! # Decoding
//!
//! [`decode::Decoder`] takes H.264, H.265, and AV1 access units and returns [`cuda::Buffer`]s, which
//! stay on the GPU until [`cuda::Buffer::download`] copies one out. Start with [`cuda::open`].
//!
//! [`cuvid`] exposes the NVDEC (CUVID) entry points underneath as a dlopen'd function table.

#![warn(missing_docs)]

pub mod cuda;
pub mod cuvid;
pub mod decode;
mod loader;
pub mod safe;
pub mod sys;

pub use safe::*;
