#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod codec;
#[forbid(unsafe_code)]
mod ice;
#[forbid(unsafe_code)]
mod ring;
#[forbid(unsafe_code)]
mod rtcp;
#[forbid(unsafe_code)]
mod rtp;
#[forbid(unsafe_code)]
mod sdp;
#[forbid(unsafe_code)]
mod stun;

pub use codec::*;
pub use ice::*;
pub use ring::*;
pub use rtcp::*;
pub use rtp::*;
pub use sdp::*;
pub use stun::{Address, Binding, Class, Role, StunMessage, write_stun};
