#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod codec;
#[forbid(unsafe_code)]
mod ring;
#[forbid(unsafe_code)]
mod rtcp;
#[forbid(unsafe_code)]
mod rtp;

pub use codec::*;
pub use ring::*;
pub use rtcp::*;
pub use rtp::*;
