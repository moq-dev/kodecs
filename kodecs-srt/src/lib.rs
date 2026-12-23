//! Sans-io [SRT](https://github.com/Haivision/srt) in live mode: the HSv5 caller and
//! listener handshakes, stream IDs and their access-control syntax, negotiated TSBPD
//! latency, AES-CTR encryption under a passphrase, ACK/NAK retransmission, too-late packet
//! drop, and statistics.
//!
//! Nothing here touches a socket or a clock. Feed the state machines the datagrams you
//! receive and the current [`Instant`], and send the datagrams they return. Use
//! [`Instant::from_elapsed`] with the time elapsed since a fixed monotonic origin shared by
//! a listener, its connections, and their timers. Every call returns without waiting.
//!
//! To call a listener, drive a [`Connection`]. To accept callers, drive a [`Listener`], which hands
//! out a [`Connection`] for each. Both show a whole driver.
//!
//! The next breaking release deletes the API those two replace: [`caller`],
//! [`listener::MultiplexListener`], [`connection::DuplexConnection`], [`packet`], [`options`], and
//! [`settings`].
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
// Time and randomness come only from the driver. See clippy.toml.
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]
// The public API is what a driver names; everything else stays crate-private.
#![warn(unreachable_pub, unnameable_types)]

mod instant;
pub use instant::Instant;

mod conn;
pub use conn::{Config, ConfigError, Connection, Dial, Event, Negotiated, Reason, Received, SendError, Transmit};
pub use listener::accept::{AcceptError, ConnectionId, Incoming, Listener, ListenerEvent};
pub use options::{KeySize, MediaDirection, OptionsError, Passphrase, StreamId, StreamIdError};
pub use packet::control::Unsupported;
pub use protocol::pending_connection::HandshakeError;
#[doc(inline)]
pub use settings::KeySettings as Encryption;

/// Stream id access-control syntax and the reasons a handshake is refused.
pub mod access;
pub mod caller;
/// An open connection's state machine.
pub mod connection;
#[cfg(any(test, feature = "fuzz"))]
pub mod fuzz;
/// The listener, which multiplexes handshakes and connections on one socket.
pub mod listener;
/// Socket options, as libsrt names them.
pub mod options;
/// The datagram a driver parses and serializes.
pub mod packet;
mod protocol;
mod rng;
/// Validated options for the listener and caller.
pub mod settings;
/// Connection and listener statistics.
pub mod statistics;
#[cfg(test)]
mod tests;
