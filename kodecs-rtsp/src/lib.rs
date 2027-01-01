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

#[cfg(test)]
#[forbid(unsafe_code)]
mod test;
