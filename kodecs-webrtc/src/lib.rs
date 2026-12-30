#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod codec;
#[forbid(unsafe_code)]
mod ice;
#[cfg(feature = "session")]
#[forbid(unsafe_code)]
mod identity;
#[forbid(unsafe_code)]
mod ring;
#[forbid(unsafe_code)]
mod rtcp;
#[forbid(unsafe_code)]
mod rtp;
#[forbid(unsafe_code)]
mod sdp;
#[cfg(feature = "session")]
#[forbid(unsafe_code)]
mod session;
#[forbid(unsafe_code)]
mod srtp;
#[forbid(unsafe_code)]
mod stun;

pub use api::{Protocol, demux};
pub use codec::*;
pub use ice::*;
#[cfg(feature = "session")]
pub use identity::{DtlsIdentity, IdentityError};
pub use ring::*;
pub use rtcp::*;
pub use rtp::*;
pub use sdp::*;
#[cfg(feature = "session")]
pub use session::*;
pub use srtp::*;
pub use stun::{Address, Binding, Class, Role, StunMessage, write_stun};
