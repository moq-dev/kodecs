//! Recover packet positions on the PCR clock independently of input read boundaries.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[cfg(test)]
use super::mux_rate::PCR_WRAP;
#[cfg(test)]
use super::psi;
use crate::engine::{ClockCore, ClockError, ClockStep};
use crate::error::{malformed, unsupported};
#[cfg(test)]
use crate::pes::STAGING_BYTES_MAX;
use crate::work::work;
use crate::{Error, Pid};

/// A contiguous sequence of aligned packets from a single read, with what its caller attached.
#[non_exhaustive]
pub struct Input<T = ()> {
	/// Whole 188-byte transport packets.
	pub payload: bytes::Bytes,
	/// Whether the first packet starts a random access point.
	pub keyframe: bool,
	/// When the bytes arrived.
	pub arrived: Instant,
	/// When the caller read them.
	pub read: Instant,
	/// True if the preceding packets were lost.
	pub after_loss: bool,
	/// Returned with the first run cut from this read.
	pub attached: T,
}

impl<T> Input<T> {
	/// `payload`, whole packets that arrived at `arrived` and were read then, following on from
	/// the read before with no random access point.
	pub fn new(payload: bytes::Bytes, arrived: Instant, attached: T) -> Self {
		Self {
			payload,
			keyframe: false,
			arrived,
			read: arrived,
			after_loss: false,
			attached,
		}
	}
}

/// Recover timed runs of packets using a declared or discovered PCR PID.
///
/// A read is cut into runs at its PCRs, and what the caller attached to it comes back with the
/// first ([`Timed::attached`]).
pub struct Clock<T = ()> {
	core: ClockCore,
	/// Ready runs followed by pending runs, in exact FIFO lockstep with `core`.
	runs: VecDeque<Timed<T>>,
	/// Unconsumed input buffers, in exact FIFO lockstep with `core`.
	inputs: VecDeque<InputBuffer<T>>,
}

struct InputBuffer<T> {
	payload: bytes::Bytes,
	arrived: Instant,
	read: Instant,
	attached: Option<T>,
}

fn try_copy_bytes(slice: &[u8]) -> Option<bytes::Bytes> {
	let mut buf = Vec::new();
	buf.try_reserve_exact(slice.len()).ok()?;
	buf.extend_from_slice(slice);
	Some(bytes::Bytes::from(buf))
}

fn clock_error(error: ClockError) -> Error {
	match error {
		ClockError::InvalidObject => Error::InvalidObject,
		ClockError::OutOfMemory => Error::OutOfMemory,
		ClockError::InvalidPcrPid => unsupported!("invalid MPEG-TS PCR PID"),
		ClockError::InvalidPmtPid(pid) => malformed!("invalid PMT PID {}", Pid(pid)),
		ClockError::ProbeBudgetExhausted => Error::MissingClock {
			when: "the MPEG-TS probe budget was exhausted",
		},
		ClockError::MissingClockAtEof => Error::MissingClock { when: "input ended" },
		ClockError::NoPcrFound => unsupported!("no PCR found in the transport stream"),
		ClockError::BadInterval => unsupported!("invalid PCR interval"),
		ClockError::BufferLimit => Error::Limit(crate::error::LimitKind::ReleaseClockBuffer),
		ClockError::NoPendingRun => unsupported!("no pending run to extrapolate"),
	}
}

impl<T> Default for Clock<T> {
	fn default() -> Self {
		Self {
			core: ClockCore::new(),
			runs: VecDeque::new(),
			inputs: VecDeque::new(),
		}
	}
}

/// One contiguous run of packets on the recovered clock.
#[non_exhaustive]
pub struct Timed<T = ()> {
	/// Whole transport packets in original order.
	pub payload: bytes::Bytes,
	/// Whether this run starts at a random access point.
	pub keyframe: bool,
	/// Presentation time of the first packet on the recovered clock.
	pub timestamp: Duration,
	/// Arrival time of the input supplying this run.
	pub arrived: Instant,
	/// Time the caller read the input supplying this run.
	pub read: Instant,
	/// Clock generation at the first packet.
	pub restart: u64,
	/// Whether packets preceding this run were lost.
	pub after_loss: bool,
	/// Whether a second advancing PCR sample was unavailable.
	pub provisional: bool,
	/// The PID of the PCR that opens the run, or before any, the one the tables name.
	pub pcr_pid: Option<Pid>,
	/// What the caller attached to the read this run opens ([`Input::attached`]), or `None` for a
	/// later run of the same read.
	pub attached: Option<T>,
}

impl<T> Clock<T> {
	/// Whether all queued and partially timed runs have been drained.
	pub fn is_empty(&self) -> bool {
		self.core.is_empty()
	}

	/// Clock restarts since the first sample.
	pub fn restarts(&self) -> u64 {
		self.core.restarts()
	}

	/// The packets of every run on hand, in order, with the time of those the clock has placed.
	pub fn held(&self) -> impl Iterator<Item = (Option<Duration>, &[u8])> {
		let ready_len = self.core.ready_len();
		let runs = self.runs.iter().enumerate().map(move |(index, run)| {
			let timestamp = if index < ready_len {
				self.core.ready_timestamp(index).map(Duration::from_micros)
			} else {
				None
			};
			(timestamp, &run.payload[..])
		});
		let inputs = self.inputs.iter().enumerate().map(|(index, input)| {
			let from = self.core.input_from(index).unwrap_or(input.payload.len());
			(None, input.payload.get(from..).unwrap_or_default())
		});
		runs.chain(inputs)
	}

	/// Select a PCR PID explicitly, or follow `program` in the tables, or the PAT's first without one.
	/// A `program` the PAT does not list is awaited.
	pub fn declare(&mut self, pid: Option<Pid>, program: Option<u16>) -> crate::Result<()> {
		self.core.declare(pid.map(Pid::as_u16), program).map_err(clock_error)
	}

	#[cfg(test)]
	fn pid(&self) -> Option<Pid> {
		self.core.pid().map(Pid)
	}

	/// Queue an aligned read. Drain available runs with [`Self::next`] before the next read.
	///
	/// On [`Error::OutOfMemory`], the whole read can be retried.
	/// Without a declared PCR PID, both refuse a PAT giving the program followed an invalid PMT PID.
	pub fn push(&mut self, frame: Input<T>) -> crate::Result<()> {
		work(frame.payload.len() / crate::packet::PACKET_SIZE);
		self.inputs.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
		let _ = self
			.core
			.push(&frame.payload, frame.keyframe, frame.after_loss)
			.map_err(clock_error)?;
		self.inputs.push_back(InputBuffer {
			payload: frame.payload,
			arrived: frame.arrived,
			read: frame.read,
			attached: Some(frame.attached),
		});
		Ok(())
	}

	/// End the current interpolation interval after dropped packets.
	pub fn loss(&mut self) -> crate::Result<()> {
		let steps = self.core.loss().map_err(clock_error)?;
		work(steps);
		Ok(())
	}

	/// Return one run. Immediate mode can release runs before a second PCR arrives.
	pub fn next(&mut self, immediate: bool) -> crate::Result<Option<Timed<T>>> {
		loop {
			if let Some(meta) = self.core.pop_ready() {
				return Ok(Some(self.take_ready(meta)?));
			}
			if self.inputs.is_empty() || (!self.core.started() && self.core.pid().is_none()) {
				return Ok(None);
			}
			// Reserve room before stepping so materializing newly cut runs cannot fail or abort.
			self.runs.try_reserve(2).map_err(|_| Error::OutOfMemory)?;
			let cut_budget = self.runs.capacity().saturating_sub(self.runs.len());
			let payload = self.inputs.front().map_or(&[][..], |input| &input.payload[..]);
			let step = self.core.step(payload, immediate, cut_budget);
			let cuts = self.core.cut_count();
			let consumed = matches!(
				step,
				Ok((ClockStep::ConsumedInput, _)) | Err((ClockError::BufferLimit, _))
			);
			if cuts > 0 {
				self.flush_cuts(cuts, consumed);
			} else if consumed {
				self.inputs.pop_front();
			}
			match step {
				Ok((outcome, steps)) => {
					work(steps);
					match outcome {
						ClockStep::Ready => {
							if let Some(meta) = self.core.pop_ready() {
								return Ok(Some(self.take_ready(meta)?));
							}
						}
						ClockStep::ConsumedInput | ClockStep::FlushCuts => {}
						ClockStep::Wait => return Ok(None),
					}
				}
				Err((error, steps)) => {
					work(steps);
					return Err(clock_error(error));
				}
			}
		}
	}

	fn flush_cuts(&mut self, cuts: usize, consumed: bool) {
		// Fast path: the whole front chunk became one single run, so move its Bytes without slicing.
		if consumed
			&& cuts == 1
			&& let Some(cut) = self.core.cut(0)
			&& let Some(input) = self.inputs.front()
			&& cut.from == 0
			&& cut.to == input.payload.len()
			&& !cut.copy_small
			&& let Some(mut input) = self.inputs.pop_front()
		{
			self.runs.push_back(Timed {
				payload: input.payload,
				keyframe: cut.keyframe,
				timestamp: Duration::ZERO,
				arrived: input.arrived,
				read: input.read,
				restart: cut.restart,
				after_loss: cut.after_loss,
				provisional: false,
				pcr_pid: cut.pcr_pid.map(Pid),
				attached: if cut.takes_attached {
					input.attached.take()
				} else {
					None
				},
			});
			return;
		}
		if let Some(input) = self.inputs.front_mut() {
			for index in 0..cuts {
				let Some(cut) = self.core.cut(index) else {
					break;
				};
				let slice = input.payload.get(cut.from..cut.to).unwrap_or_default();
				let payload = if cut.copy_small {
					try_copy_bytes(slice).unwrap_or_else(|| input.payload.slice(cut.from..cut.to))
				} else {
					input.payload.slice(cut.from..cut.to)
				};
				self.runs.push_back(Timed {
					payload,
					keyframe: cut.keyframe,
					timestamp: Duration::ZERO,
					arrived: input.arrived,
					read: input.read,
					restart: cut.restart,
					after_loss: cut.after_loss,
					provisional: false,
					pcr_pid: cut.pcr_pid.map(Pid),
					attached: if cut.takes_attached {
						input.attached.take()
					} else {
						None
					},
				});
			}
		}
		if consumed {
			self.inputs.pop_front();
		}
	}

	fn take_ready(&mut self, meta: crate::engine::ReadyMeta) -> crate::Result<Timed<T>> {
		let mut item = self.runs.pop_front().ok_or_else(|| unsupported!("no pending run"))?;
		item.timestamp = Duration::from_micros(meta.timestamp_us);
		item.provisional = meta.provisional;
		Ok(item)
	}

	/// After draining input, extrapolate the tail and make it available to [`Self::next`].
	pub fn finish(&mut self) -> crate::Result<()> {
		let steps = self.core.finish().map_err(clock_error)?;
		work(steps);
		Ok(())
	}

	/// Discard packets that cannot be paced after input ends before the first PCR.
	pub fn discard_unclocked(&mut self) -> bool {
		if !self.core.discard_unclocked() {
			return false;
		}
		self.inputs.clear();
		self.runs.clear();
		true
	}

	/// The opening packet run's provisional time if the next sample has yet to arrive.
	pub fn estimate(&self) -> crate::Result<Option<(Duration, &Timed<T>)>> {
		let Some(micros) = self.core.estimate().map_err(clock_error)? else {
			return Ok(None);
		};
		let Some(item) = self.runs.get(self.core.ready_len()) else {
			return Ok(None);
		};
		Ok(Some((Duration::from_micros(micros), item)))
	}

	/// Whether the current interval contains two advancing samples.
	pub fn has_rate(&self) -> bool {
		self.core.has_rate()
	}

	/// Commit the next run's extrapolated time once its deadline leaves no time for another PCR.
	pub fn extrapolate(&mut self) -> crate::Result<()> {
		self.core.extrapolate().map_err(clock_error)
	}
}

#[cfg(test)]
mod test;
