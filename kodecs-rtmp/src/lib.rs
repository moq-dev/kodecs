//! Networking-agnostic RTMP: a [`Server`] and a [`Client`] that each take a connection from its
//! first byte to its one publish or playback, then hand it to a role with only the calls that
//! make sense there.
//!
//! | | The client publishes | The client plays |
//! | --- | --- | --- |
//! | We serve | [`server::Publisher`] receives | [`server::Player`] sends |
//! | We dial | [`client::Publisher`] sends | [`client::Player`] receives |
//!
//! Nothing here opens a socket or reads a clock. Every state of a connection holds its [`Io`]:
//! write the slices from [`Io::outgoing_slices`], hand [`Io::read`] what the socket returns, and poll the
//! state with the monotonic time elapsed since the connection began. A poll answers what the
//! peer asked, returns what it sent, and hands off to the next state once the peer has asked or answered.
//! [`server`] and [`client`] show the loop.
//!
//! Audio, video, and script data cross as the bytes of an FLV tag's body, neither parsed nor
//! validated. Read script data such as `onMetaData` with [`amf0::Values::decode`], and write it
//! with [`amf0::serialize`]. Enhanced RTMP capabilities go out through
//! [`server::Config::connect_properties`] and [`client::Config::connect_properties`], and the
//! peer's arrive in [`server::Connect`] and [`client::Connected`].
//!
//! Forked from the unmaintained `rml_rtmp` 0.8.0
//! (github.com/KallDrexx/rust-media-libs, MIT, Copyright (c) Matthew Shapiro;
//! see LICENSE). The `amf0` module forks rml_amf0 0.3.0 from the same project and
//! license. It was vendored in moq-dev/moq's `moq-rtmp` before moving here, and
//! carries that crate's hardening for untrusted input:
//! - borrowed AMF0 receive views, bounded nesting, and a nonzero incoming chunk size.
//! - independent per-CSID message assembly with bounded connection state.
//! - replies that hold back reading until they are sent, so a peer that never reads them stalls
//!   instead of growing memory.
//!
//! # Implementation
//!
//! Rattle proves termination and absence of panics in the 64-bit MIR for the
//! wire formats, session transitions, flow control and I/O accounting.
//! Tests check the generated Rust against the
//! interpreter. Its private runtime must preserve slice lifetimes, layout and
//! unique ownership of transferred vectors, including their lengths and capacities.
#![cfg_attr(not(any(test, feature = "fuzz")), deny(unsafe_code))]
#![warn(missing_docs)]
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]
#![warn(unreachable_pub, unnameable_types)]
// mir2rs emits the generated translation and runtime into private modules.
// Rattle proves its MIR, while the handwritten protocol and session shells remain safe Rust.
include!(concat!(env!("OUT_DIR"), "/modules.rs"));

// mir2rs uses UnsafeCell for owned state. Shared methods only inspect that
// state, and every operation that changes or frees it needs exclusive access.
#[cfg(any(test, feature = "fuzz"))]
impl std::panic::RefUnwindSafe for api::Encoder {}
impl std::panic::RefUnwindSafe for api::Headers {}
impl std::panic::RefUnwindSafe for api::Decoder {}
impl std::panic::RefUnwindSafe for api::Handshake {}
impl std::panic::RefUnwindSafe for api::Cursor {}
impl std::panic::RefUnwindSafe for api::Link {}
impl std::panic::RefUnwindSafe for api::Pool {}
impl std::panic::RefUnwindSafe for api::ClientSession {}
impl std::panic::RefUnwindSafe for api::ServerSession {}

#[cfg(test)]
mod test;

#[cfg_attr(not(any(test, feature = "fuzz")), forbid(unsafe_code))]
pub mod amf0;
#[forbid(unsafe_code)]
pub mod client;
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
#[forbid(unsafe_code)]
pub mod server;
#[forbid(unsafe_code)]
pub mod time;

#[forbid(unsafe_code)]
mod capabilities;
#[forbid(unsafe_code)]
mod chunk_io;
#[cfg(any(test, feature = "fuzz"))]
#[forbid(unsafe_code)]
mod drive;
#[forbid(unsafe_code)]
mod error;
#[cfg(test)]
#[forbid(unsafe_code)]
mod handshake;
#[forbid(unsafe_code)]
mod io;
#[forbid(unsafe_code)]
mod messages;
#[forbid(unsafe_code)]
mod publish_mode;

pub use capabilities::FourCcSupport;
pub use client::Client;
pub use error::{Error, Limit, Unsupported};
pub use io::Io;
pub use publish_mode::PublishMode;
pub use server::Server;

/// Connections move between threads and across `catch_unwind` in their callers.
#[cfg(test)]
#[test]
fn connections_stay_send_sync_and_unwind_safe() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<Client<client::Publisher>>();
	check::<Client<client::Player>>();
	check::<client::Publisher>();
	check::<client::Player>();
	check::<Server>();
	check::<server::Request>();
	check::<server::Publisher>();
	check::<server::Player>();
	check::<Io>();
}
