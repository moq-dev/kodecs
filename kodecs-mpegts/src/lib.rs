#![doc = include_str!("../README.md")]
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

pub mod clock;
pub mod damage;
pub mod demux;
pub mod descriptor;
mod error;
#[cfg(feature = "fuzz")]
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

pub use error::{Error, Result};
pub use packet::Pid;

#[cfg(test)]
mod fixture;
