//! Sans-IO MPEG transport stream parsing, packetization, scheduling, and clock recovery.
//!
//! Feed chunks and arrival times to [`demux::Demux`]. Read packets with [`demux::Demux::next`]
//! and call [`demux::Demux::drain`] to release consumed input. [`clock::ProgramClock`] tracks
//! program timing. To write a stream, build tables with [`psi`], packetize with [`mod@write`] and
//! drive [`schedule::Schedule`] with the caller's clock. See the
//! [demux loop and scheduling guide](https://github.com/moq-dev/kodecs/blob/main/kodecs-mpegts/README.md).

#![forbid(unsafe_code)]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects,
		clippy::await_holding_lock
	)
)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod clock;
pub mod damage;
pub mod demux;
pub mod descriptor;
mod error;
#[cfg(feature = "fuzz")]
#[doc(hidden)]
pub mod fuzz;
pub mod health;
pub mod mux_rate;
pub mod packet;
pub mod pes;
pub mod psi;
pub mod release_clock;
pub mod schedule;
pub mod si;
pub mod step;
pub mod video;
mod work;
pub mod write;

pub use error::{Error, LimitKind, Result, VideoTimingKind};
pub use packet::Pid;

#[cfg(test)]
mod fixture;
