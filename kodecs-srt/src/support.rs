//! What the tests and the fuzz targets build and take apart by hand.

use std::ops::Range;

#[cfg(test)]
use crate::{Instant, protocol::time::TimeBase};
use crate::{api, packet::*};

/// The bits of an SRT handshake's flags.
#[cfg(test)]
pub(crate) mod flags {
	pub(crate) const TSBPDSND: u32 = 1;
	pub(crate) const TSBPDRCV: u32 = 2;
	pub(crate) const HAICRYPT: u32 = 4;
	pub(crate) const TLPKTDROP: u32 = 8;
	pub(crate) const NAKREPORT: u32 = 0x10;
	pub(crate) const REXMITFLG: u32 = 0x20;
	pub(crate) const PACKET_FILTER: u32 = 0x80;
	/// All that this crate does.
	pub(crate) const SUPPORTED: u32 = TSBPDSND | TSBPDRCV | HAICRYPT | TLPKTDROP | NAKREPORT | REXMITFLG;
}

/// The most data packets that leave at once.
#[cfg(test)]
pub(crate) const BURST: u32 = 6;

/// The version of libsrt that this crate says it is.
#[cfg(test)]
pub(crate) const VERSION: u32 = 0x01_03_01;

/// 127.0.0.1 in a handshake.
#[cfg(test)]
pub(crate) fn localhost() -> [u8; 16] {
	api::address([127, 0, 0, 1])
}

impl From<Range<SeqNumber>> for CompressedLossList {
	fn from(range: Range<SeqNumber>) -> Self {
		api::range(range.start, range.end).expect("a range with packets")
	}
}

/// Joins consecutive numbers into ranges.
#[cfg(test)]
impl FromIterator<SeqNumber> for CompressedLossList {
	fn from_iter<I: IntoIterator<Item = SeqNumber>>(numbers: I) -> Self {
		let mut ranges: Vec<Range<SeqNumber>> = Vec::new();
		for number in numbers {
			match ranges.last_mut() {
				Some(range) if range.end == number => range.end = number + 1,
				_ => ranges.push(number..number + 1),
			}
		}
		Self(ranges.into_iter().flat_map(|range| Self::from(range).0).collect())
	}
}

#[cfg(test)]
impl<'a> FromIterator<&'a SeqNumber> for CompressedLossList {
	fn from_iter<I: IntoIterator<Item = &'a SeqNumber>>(numbers: I) -> Self {
		numbers.into_iter().copied().collect()
	}
}

/// A conclusion without extensions.
#[cfg(test)]
impl Default for api::HsV5Info {
	fn default() -> Self {
		Self {
			key_size: 0,
			ext_hs: None,
			ext_km: None,
			sid: None,
			oversized_sid: false,
			unsupported: None,
		}
	}
}

#[cfg(test)]
impl TimeBase {
	pub(crate) fn timestamp_from(&self, now: Instant) -> TimeStamp {
		TimeStamp(api::stamp(*self, now.nanos()))
	}
}

#[cfg(test)]
mod time {
	use std::time::Duration;

	use super::*;
	use crate::protocol::time::{Rtt, Timer};

	impl Rtt {
		pub(crate) fn new(mean: TimeSpan, variance: TimeSpan) -> Option<Self> {
			Some(Self {
				mean: mean.as_micros().try_into().ok()?,
				variance: variance.as_micros().try_into().ok()?,
			})
		}

		pub(crate) fn mean(&self) -> TimeSpan {
			TimeSpan::from_micros(self.mean.try_into().unwrap())
		}

		pub(crate) fn mean_as_duration(&self) -> Duration {
			self.mean().as_duration()
		}
	}

	/// What a side that measured little may guess.
	impl Default for Rtt {
		fn default() -> Self {
			Self {
				mean: 10_000,
				variance: 1_000,
			}
		}
	}

	impl Timer {
		pub(crate) fn next_instant(&self) -> Instant {
			Instant::from_nanos(self.next())
		}

		pub(crate) fn check_expired(&mut self, now: Instant) -> Option<u32> {
			self.expired(now.nanos())
		}
	}
}
