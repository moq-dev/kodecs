//! Networking-agnostic RTMP: the handshake, the chunk/message codec, AMF0, and the
//! high-level [`sessions::ServerSession`]/[`sessions::ClientSession`] state machines.
//! Feed them the bytes read from a socket and write back the bytes they return. The
//! server session hands back audio, video, and AMF0 script data payloads on the
//! publishing stream unparsed; read script data with [`amf0::Values::decode`]. The
//! client session hands back played audio and video unparsed, applies `onMetaData` as
//! [`sessions::StreamMetadata`], and reports other script data without its bytes.
//! Pass each session the monotonic time elapsed since its creation. It uses
//! this duration to timestamp control messages, commands, and metadata in
//! milliseconds modulo 2^32. The server setup packets and the client's Set
//! Chunk Size message on connection acceptance use timestamp zero.
//!
//! Forked from the unmaintained `rml_rtmp` 0.8.0
//! (github.com/KallDrexx/rust-media-libs, MIT, Copyright (c) Matthew Shapiro;
//! see LICENSE). The `amf0` module forks rml_amf0 0.3.0 from the same project and
//! license. It was vendored in moq-dev/moq's `moq-rtmp` before moving here, and
//! carries that crate's hardening for untrusted input:
//! - borrowed AMF0 receive views, bounded nesting, and a nonzero incoming chunk size.
//! - independent per-CSID message assembly with bounded connection state.
//! - `sessions::ServerSession::set_connect_response_properties`, so a server
//!   can advertise enhanced-RTMP capabilities in the connect `_result`.
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]

pub mod amf0;

#[cfg(test)]
#[macro_use]
mod test_utils {
	#[macro_use]
	pub mod assert_vec_contains_macro;
}

pub mod chunk_io;
#[cfg(any(test, feature = "fuzz"))]
pub mod fuzz;
pub mod handshake;
pub mod messages;
pub mod sessions;
pub mod time;

/// Sessions move between threads and across `catch_unwind` in their callers.
#[cfg(test)]
#[test]
fn sessions_stay_send_sync_and_unwind_safe() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<sessions::ServerSession>();
	check::<sessions::ClientSession>();
	check::<sessions::ServerSessionConfig>();
	check::<sessions::ClientSessionConfig>();
}
