//! Sans-io [SRT](https://github.com/Haivision/srt) in live mode: the HSv5 caller and
//! listener handshakes, stream IDs and their access-control syntax, negotiated TSBPD
//! latency, AES-CTR encryption under a passphrase, ACK/NAK retransmission, too-late packet
//! drop, and statistics.
//!
//! To call a listener, drive a [`Connection`]. To accept callers, drive a [`Listener`], which hands
//! out a [`Connection`] for each. Both show a whole driver.
//!
//! Nothing here touches a socket or a clock, and every call returns without waiting. After giving
//! either one a datagram, a payload, or the time, send every datagram
//! [`poll_transmit`](Connection::poll_transmit) returns, take what the other `poll_` methods hold,
//! and sleep until the next datagram or [`poll_timeout`](Connection::poll_timeout). Build each
//! [`Instant`] with [`Instant::from_elapsed`] from the time since one fixed monotonic origin, which
//! a listener shares with its connections.
//!
//! # Fork
//!
//! Modified from [`srt-protocol`](https://crates.io/crates/srt-protocol) 0.4.4
//! ([srt-rs](https://github.com/rosalyntg/srt-rs) at
//! [`d4c08ac4`](https://github.com/rosalyntg/srt-rs/commit/d4c08ac471), still its latest
//! commit on 2026-12-04, with no published advisories), Apache-2.0, by Russell Greene
//! and the srt-rs contributors; see LICENSE. It was forked for moq-dev/moq's `moq-srt`
//! and changed as follows:
//! - deleted rendezvous, file-mode congestion, and the URI and socket options that only
//!   those used. A peer asking for one is refused with libsrt's reject reason before access
//!   control.
//! - refuses key material it can't use with libsrt's reason, where upstream panicked: keys
//!   for a listener without a passphrase, none for one with, or a response in place of a
//!   request. A listener accepts the caller's key size only if it meets the listener's
//!   configured minimum. A key refresh must keep the connection's salt and key size, so it
//!   never derives the passphrase key again. Keys are wrapped with RustCrypto's `aes-kw`
//!   instead of a port of OpenSSL's.
//! - parses every field as hostile: no panics on short, unknown, or contradictory input,
//!   work bounded by the buffers rather than by what a peer names, and a receive buffer that
//!   holds what arrived rather than what its sequence numbers span. Unknown control
//!   types, extensions, and post-handshake SRT control packets are errors or ignored;
//!   NAK and drop-request ranges cost at most the buffer, whatever their span or order.
//! - answers inductions statelessly with keyed SYN cookies and expires silent sessions,
//!   so a listener keeps no state for an address that never completes a handshake.
//! - refuses a peer's maximum packet size below 76 bytes, which upstream looped on.
//! - fixed sequence-number arithmetic across the 31-bit wrap in the receive buffer.
//! - takes time as a caller-supplied [`Instant`].
//! - exposes only what a driver names, defaults the sender buffer to libsrt's 8192
//!   packets instead of 32, and logs through `tracing`, with a peer's malformed or
//!   unsolicited packets at debug and counted in [`statistics::SocketStatistics`].

#![warn(missing_docs)]
#![deny(unsafe_code)]
// Time and randomness come only from the driver. See clippy.toml.
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]
// The public API is what a driver names; everything else stays crate-private.
#![warn(unreachable_pub, unnameable_types)]

// mir2rs expects these private modules at the crate root. Only the generated
// translation and runtime can use unsafe. Its safe API stays crate-private.
include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod instant;
pub use instant::Instant;

#[forbid(unsafe_code)]
mod connection;
#[forbid(unsafe_code)]
mod listener;
#[forbid(unsafe_code)]
mod options;
#[forbid(unsafe_code)]
mod packet;
#[forbid(unsafe_code)]
mod protocol;
#[forbid(unsafe_code)]
mod rng;
#[forbid(unsafe_code)]
mod settings;
#[forbid(unsafe_code)]
mod state;
#[cfg(any(test, feature = "fuzz"))]
#[forbid(unsafe_code)]
mod support;

pub use connection::{Config, ConfigError, Connection, Dial, Event, Negotiated, Reason, Received, SendError, Transmit};
pub use listener::{AcceptError, ConnectionId, Incoming, Listener, ListenerEvent};
pub use options::{Encryption, KeySize, MediaDirection, OptionsError, Passphrase, StreamId, StreamIdError};
pub use packet::control::Unsupported;
pub use protocol::pending_connection::HandshakeError;

/// Stream id access-control syntax and the reasons a handshake is refused.
#[forbid(unsafe_code)]
pub mod access;
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
#[forbid(unsafe_code)]
pub mod fuzz;
/// Connection and listener statistics.
#[forbid(unsafe_code)]
pub mod statistics;

#[cfg(test)]
#[forbid(unsafe_code)]
fn decode_hex(input: impl AsRef<[u8]>) -> Result<Vec<u8>, &'static str> {
	let input = input.as_ref();
	if !input.len().is_multiple_of(2) {
		return Err("odd hex length");
	}
	input
		.chunks(2)
		.map(|pair| Some(digit(pair[0])? * 16 + digit(pair[1])?))
		.collect::<Option<Vec<_>>>()
		.ok_or("invalid hex digit")
}

#[cfg(test)]
#[forbid(unsafe_code)]
const fn digit(value: u8) -> Option<u8> {
	match value {
		b'0'..=b'9' => Some(value - b'0'),
		b'a'..=b'f' => Some(value - b'a' + 10),
		b'A'..=b'F' => Some(value - b'A' + 10),
		_ => None,
	}
}

#[cfg(test)]
#[macro_export]
#[expect(missing_docs, reason = "test-only compatibility macro")]
macro_rules! assert_matches {
	($value:expr, $pattern:pat $(if $guard:expr)? $(,)?) => {
		match $value {
			$pattern $(if $guard)? => {},
			other => panic!("assertion failed: {other:?} does not match {}", stringify!($pattern)),
		}
	};
}

#[cfg(test)]
#[forbid(unsafe_code)]
mod tests;
