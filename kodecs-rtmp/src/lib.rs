#![cfg_attr(not(any(test, feature = "fuzz")), forbid(unsafe_code))]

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
//! write what [`Io::outgoing`] holds, hand [`Io::read`] what the socket returns, and poll the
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
//! # Upstream
//!
//! Checked upstream `master` through
//! [`953fc41df2369d64e9c677369c706da797592e49`](https://github.com/KallDrexx/rust-media-libs/commit/953fc41df2369d64e9c677369c706da797592e49)
//! (2023-05-31) on 2026-12-04, starting from rml_rtmp 0.8.0
//! ([`a25df6bc`](https://github.com/KallDrexx/rust-media-libs/commit/a25df6bc35cdc33f21f7a35efc97e700dcc8fa17))
//! and rml_amf0 0.3.0. All four subsequent commits were checked:
//! - [`ec5935a9`](https://github.com/KallDrexx/rust-media-libs/commit/ec5935a97005c7f8a4e75590b95445758a57cccd)
//!   changes connection IDs only in an example we do not vendor.
//! - [`4508e466`](https://github.com/KallDrexx/rust-media-libs/commit/4508e4663798a470fcb9f087983c72199c8ca475)
//!   fixes short reads/writes. The chunk serializer appends whole slices.
//!   AMF0's borrowed decoder requires the entire
//!   string/property name via checked slice splitting, with truncation tests.
//!   Its remaining changes are reference cleanup or unvendored examples/tools.
//! - [`bac6a385`](https://github.com/KallDrexx/rust-media-libs/commit/bac6a3857f056671113169bcb4db0aeff4177951)
//!   simplifies an unvendored example's socket writer.
//! - [`953fc41d`](https://github.com/KallDrexx/rust-media-libs/commit/953fc41df2369d64e9c677369c706da797592e49)
//!   makes publish modes case-insensitive, already present in [`PublishMode`].
//!
//! No code ports were needed. The upstream repository advisories, GitHub
//! Advisory Database (both crate names), and RustSec advisory database had no
//! published advisories for rml_rtmp or rml_amf0 on that date. Upstream has had
//! no commits since the checked head.
#![warn(missing_docs)]
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]
#![warn(unreachable_pub, unnameable_types)]

pub mod amf0;
pub mod client;
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
pub mod server;
pub mod time;

mod capabilities;
mod chunk_io;
mod connection;
#[cfg(any(test, feature = "fuzz"))]
mod drive;
mod error;
mod handshake;
mod io;
mod messages;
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
