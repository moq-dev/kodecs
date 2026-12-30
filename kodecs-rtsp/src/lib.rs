#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod auth;
pub use auth::Credentials;
#[forbid(unsafe_code)]
mod client;
pub use client::*;
#[forbid(unsafe_code)]
mod media;
pub use media::*;

// RTP assembly and RTSP sessions wrap generated mutable state. The generated
// shared methods inspect it, while mutations require `&mut` access.
impl std::panic::RefUnwindSafe for api::Receiver {}
impl std::panic::RefUnwindSafe for api::Driver {}

#[cfg(test)]
#[forbid(unsafe_code)]
mod test;
