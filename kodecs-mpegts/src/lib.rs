//! Sans-IO MPEG transport stream parsing, packetization, scheduling, and clock recovery.
//!
//! Feed chunks and arrival times to [`demux::Demux`]. Read packets with [`demux::Demux::next`]
//! and call [`demux::Demux::drain`] to release consumed input. [`clock::ProgramClock`] tracks
//! program timing. To write a stream, build tables with [`psi`], packetize with [`mod@write`] and
//! drive [`schedule::Schedule`] with the caller's clock. See the
//! [demux loop and scheduling guide](https://github.com/moq-dev/kodecs/blob/main/kodecs-mpegts/README.md).

#![deny(unsafe_code)]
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

// mir2rs generates crate-relative paths to its runtime. Keep the safe exports
// private as well, so only the existing Rust shell defines the public API.
#[expect(
	unsafe_code,
	clippy::allow_attributes,
	clippy::allow_attributes_without_reason,
	reason = "mir2rs generates the runtime and its own lint attributes"
)]
#[allow(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	clippy::panic,
	clippy::unwrap_used,
	clippy::expect_used,
	unnameable_types,
	reason = "generated from proven MIR, and private"
)]
mod engine {
	#[cfg(rattle_packaged)]
	include!("generated/lib.rs");
	#[cfg(not(rattle_packaged))]
	include!(concat!(env!("OUT_DIR"), "/generated/lib.rs"));

	pub(super) mod runtime {
		pub(crate) mod mir {
			pub use super::super::mir::*;
		}
		pub(crate) mod rt {
			pub use super::super::rt::*;
		}
		pub(crate) mod simd {
			pub use super::super::simd::*;
		}
	}
}
use engine::runtime::{mir, rt, simd};

// mir2rs wraps owned state in UnsafeCell. Shared methods only read it.
// Mutation and destruction require exclusive access.
impl std::panic::RefUnwindSafe for engine::Input {}
impl std::panic::RefUnwindSafe for engine::Routes {}
impl std::panic::RefUnwindSafe for engine::Pictures {}
impl std::panic::RefUnwindSafe for engine::Planner {}
impl std::panic::RefUnwindSafe for engine::Cadence {}
impl std::panic::RefUnwindSafe for engine::Lookahead {}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[forbid(unsafe_code)]
pub mod clock;
#[forbid(unsafe_code)]
pub mod damage;
#[forbid(unsafe_code)]
pub mod demux;
#[forbid(unsafe_code)]
pub mod descriptor;
#[forbid(unsafe_code)]
mod error;
#[cfg(feature = "fuzz")]
#[doc(hidden)]
#[forbid(unsafe_code)]
pub mod fuzz;
#[forbid(unsafe_code)]
pub mod health;
#[forbid(unsafe_code)]
pub mod mux_rate;
#[forbid(unsafe_code)]
pub mod packet;
#[forbid(unsafe_code)]
pub mod pes;
#[forbid(unsafe_code)]
pub mod psi;
#[forbid(unsafe_code)]
pub mod release_clock;
#[forbid(unsafe_code)]
pub mod schedule;
#[forbid(unsafe_code)]
pub mod si;
#[forbid(unsafe_code)]
pub mod step;
#[forbid(unsafe_code)]
pub mod video;
#[forbid(unsafe_code)]
mod work;
#[forbid(unsafe_code)]
pub mod write;

pub use error::{Error, LimitKind, Result, VideoTimingKind};
pub use packet::Pid;

#[cfg(test)]
#[forbid(unsafe_code)]
mod fixture;
#[cfg(test)]
#[forbid(unsafe_code)]
mod model;
