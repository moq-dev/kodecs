//! Recover packet positions on the PCR clock independently of input read boundaries.

use std::collections::VecDeque;

use crate::Pid;
use std::time::Instant;

use super::error::unsupported;
use super::health::Multiplex;
use super::mux_rate::PCR_WRAP;
use super::psi::{self, Pmt};
use crate::Error;
use crate::clock::{PCR_OFFSET, Sample, TICKS_PER_MICRO, locate, splice};
use crate::packet::{PatReader, SectionReassembler, adaptation_valid, discontinuity_indicator, pcr};
use crate::pes::STAGING_BYTES_MAX;
use crate::work::work;
use std::time::Duration;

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
	declared: Option<Pid>,
	program: Option<u16>,
	/// The continuity of the table PIDs, which alone need any.
	continuity: Multiplex,
	pat: PatReader,
	pmt: SectionReassembler,
	association: Option<psi::Association>,
	pmt_pcr_pid: Option<Pid>,
	// A read may start after its PAT and PMT. Keep its opening packets until the next PMT
	// names the PID, then use the PCRs already in those packets to recover their timing.
	probed: u64,

	probe_loss: bool,

	offset: u64,
	pending_break: bool,
	after_loss: bool,
	// The samples straddle the pending runs, except at a loss, a restart, or EOF.
	samples: VecDeque<Sample>,
	last: Option<(Pid, u64, Sample)>,
	last_micros: Option<u64>,
	pending: VecDeque<(u64, Timed<T>)>,
	ready: VecDeque<Timed<T>>,
	pending_bytes: u64,
	input: VecDeque<Cursor<T>>,
	restarts: u64,
}

impl<T> Default for Clock<T> {
	fn default() -> Self {
		Self {
			declared: None,
			program: None,
			continuity: Multiplex::default(),
			pat: PatReader::default(),
			pmt: SectionReassembler::default(),
			association: None,
			pmt_pcr_pid: None,
			probed: 0,
			probe_loss: false,
			offset: 0,
			pending_break: false,
			after_loss: false,
			samples: VecDeque::new(),
			last: None,
			last_micros: None,
			pending: VecDeque::new(),
			ready: VecDeque::new(),
			pending_bytes: 0,
			input: VecDeque::new(),
			restarts: 0,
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

struct Cursor<T> {
	payload: bytes::Bytes,
	keyframe: bool,
	arrived: Instant,
	read: Instant,
	attached: Option<T>,
	from: usize,
	cursor: usize,
	after_loss: bool,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "only whole packets enter the byte cursor, pending runs partition that input and PCR differences are modulo 42 bits"
)]
impl<T> Clock<T> {
	/// Whether all queued and partially timed runs have been drained.
	pub fn is_empty(&self) -> bool {
		self.input.is_empty() && self.pending.is_empty() && self.ready.is_empty()
	}

	/// Clock restarts since the first sample.
	pub fn restarts(&self) -> u64 {
		self.restarts
	}

	/// The packets of every run on hand, in order, with the time of those the clock has placed.
	pub fn held(&self) -> impl Iterator<Item = (Option<Duration>, &[u8])> {
		let ready = self.ready.iter().map(|run| (Some(run.timestamp), &run.payload[..]));
		let pending = self.pending.iter().map(|(_, run)| (None, &run.payload[..]));
		let input = self
			.input
			.iter()
			.map(|input| (None, input.payload.get(input.from..).unwrap_or_default()));
		ready.chain(pending).chain(input)
	}

	/// Select a PCR PID explicitly, or follow the specified program in the tables.
	pub fn declare(&mut self, pid: Option<Pid>, program: Option<u16>) -> crate::Result<()> {
		if pid.is_some_and(|pid| pid == Pid::PAT || pid == Pid::NULL) {
			return Err(unsupported!("invalid MPEG-TS PCR PID"));
		}
		if self.declared != pid || self.program != program {
			self.declared = pid;
			self.program = program;
			self.continuity = Multiplex::default();
			self.pat = PatReader::default();
			self.pmt = SectionReassembler::default();
			self.association = None;
			self.pmt_pcr_pid = None;
		}
		Ok(())
	}

	fn pid(&self) -> Option<Pid> {
		self.declared.or(self.pmt_pcr_pid)
	}

	/// Queue an aligned read. Drain available runs with [`Self::next`] before the next read.
	pub fn push(&mut self, frame: Input<T>) -> crate::Result<()> {
		let (packets, rest) = frame.payload.as_chunks::<{ crate::packet::PACKET_SIZE }>();
		work(packets.len());
		if packets.is_empty() || !rest.is_empty() || packets.iter().any(|packet| packet[0] != 0x47) {
			return Err(Error::InvalidObject);
		}
		if self.last.is_none() && self.pid().is_none() {
			for packet in packets {
				// All inputs contain at least one packet. Limit the byte span so read
				// granularity cannot change whether an otherwise valid stream fits.
				self.probed += crate::packet::PACKET_SIZE as u64;
				if self.probed.saturating_sub(self.offset) > STAGING_BYTES_MAX as u64 {
					return Err(Error::MissingClock {
						when: "the MPEG-TS probe budget was exhausted",
					});
				}
				self.tables(Pid::of(packet), packet);
				if self.pid().is_some() {
					break;
				}
			}
		}
		let probe_loss = std::mem::take(&mut self.probe_loss);
		let after_loss = frame.after_loss;
		self.input.push_back(Cursor {
			payload: frame.payload,
			keyframe: frame.keyframe,
			arrived: frame.arrived,
			read: frame.read,
			attached: Some(frame.attached),
			from: 0,
			cursor: 0,
			after_loss: after_loss || probe_loss,
		});
		Ok(())
	}

	/// End the current interpolation interval after dropped packets.
	pub fn loss(&mut self) -> crate::Result<()> {
		if self.last.is_none() && self.pid().is_none() {
			self.probe_loss = true;
			return Ok(());
		}
		self.gap()
	}

	fn gap(&mut self) -> crate::Result<()> {
		// The byte positions on the two sides of a loss do not share a rate.
		self.drain(false, false)?;
		self.samples.clear();
		self.after_loss = true;
		Ok(())
	}

	/// Return one run. Immediate mode can release runs before a second PCR arrives.
	pub fn next(&mut self, immediate: bool) -> crate::Result<Option<Timed<T>>> {
		loop {
			if let Some(ready) = self.ready.pop_front() {
				return Ok(Some(ready));
			}
			if self.last.is_none() && self.pid().is_none() {
				return Ok(None);
			}
			let Some(mut input) = self.input.pop_front() else {
				return Ok(None);
			};
			if std::mem::take(&mut input.after_loss) {
				self.gap()?;
			}
			while input.cursor < input.payload.len() {
				work(1);
				let to = input.cursor + crate::packet::PACKET_SIZE;
				let packet = input
					.payload
					.get(input.cursor..)
					.and_then(|tail| tail.first_chunk::<{ crate::packet::PACKET_SIZE }>())
					.ok_or(Error::InvalidObject)?;
				let pid = Pid::of(packet);
				let at = self.offset;
				if at >= self.probed {
					self.tables(pid, packet);
				}
				self.offset += crate::packet::PACKET_SIZE as u64;
				if self.pid() == Some(pid) && packet[1] & 0x80 == 0 && adaptation_valid(packet) {
					self.pending_break |= discontinuity_indicator(packet);
					if let Some(raw) = pcr(packet) {
						self.enqueue(&mut input, at)?;
						self.sample(pid, raw, at + PCR_OFFSET)?;
						input.cursor = to;
						if !self.ready.is_empty() {
							break;
						}
						continue;
					}
				}
				input.cursor = to;
			}
			if input.cursor < input.payload.len() {
				self.input.push_front(input);
			} else {
				self.enqueue(&mut input, self.offset)?;
				self.drain(true, immediate)?;
			}
		}
	}

	/// After draining input, extrapolate the tail and make it available to [`Self::next`].
	pub fn finish(&mut self) -> crate::Result<()> {
		if self.pending.is_empty() && self.input.is_empty() {
			return Ok(());
		}
		// A PAT that moves the PMT forgets the PID, but a sampled clock still times the tail.
		if self.last.is_none() {
			if self.pid().is_none() {
				return Err(Error::MissingClock { when: "input ended" });
			}
			return Err(unsupported!("no PCR found in the transport stream"));
		}
		self.drain(false, false)
	}

	/// Discard packets that cannot be paced after input ends before the first PCR.
	pub fn discard_unclocked(&mut self) -> bool {
		if self.last.is_some() || self.is_empty() {
			return false;
		}
		self.input.clear();
		self.pending.clear();
		self.pending_bytes = 0;
		self.probed = self.offset;

		true
	}

	/// The opening packet run's provisional time if the next sample has yet to arrive.
	pub fn estimate(&self) -> crate::Result<Option<(Duration, &Timed<T>)>> {
		// A sample from before missing packets says nothing about their successor's rate.
		if self.samples.is_empty() {
			return Ok(None);
		}
		let Some((at, item)) = self.pending.front() else {
			return Ok(None);
		};
		let Some(timestamp) = self.timestamp(*at)? else {
			return Ok(None);
		};
		Ok(Some((timestamp, item)))
	}

	/// Whether the current interval contains two advancing samples.
	pub fn has_rate(&self) -> bool {
		self.samples
			.front()
			.zip(self.samples.back())
			.is_some_and(|(first, last)| first.ticks < last.ticks)
	}

	/// Commit the next run's extrapolated time once its deadline leaves no time for another PCR.
	pub fn extrapolate(&mut self) -> crate::Result<()> {
		let (timestamp, _) = self
			.estimate()?
			.ok_or_else(|| unsupported!("no pending run to extrapolate"))?;
		self.make_ready(timestamp)?;
		Ok(())
	}

	fn enqueue(&mut self, input: &mut Cursor<T>, end: u64) -> crate::Result<()> {
		if input.from == input.cursor {
			return Ok(());
		}
		let payload = input.payload.slice(input.from..input.cursor);
		let at = end - payload.len() as u64;
		// A small slice must not pin a large input buffer.
		let payload = if payload.len() < input.payload.len() / 2 {
			bytes::Bytes::copy_from_slice(&payload)
		} else {
			payload
		};
		if self.pending_bytes + payload.len() as u64 > STAGING_BYTES_MAX as u64 {
			return Err(unsupported!("too much MPEG-TS data between PCR samples"));
		}
		self.pending_bytes += payload.len() as u64;
		self.pending.push_back((
			at,
			Timed {
				payload,
				keyframe: input.from == 0 && input.keyframe,
				timestamp: Duration::ZERO,
				arrived: input.arrived,
				read: input.read,
				restart: self.restarts,
				after_loss: std::mem::take(&mut self.after_loss),
				provisional: false,
				pcr_pid: self.last.map(|(pid, ..)| pid).or(self.pid()),
				attached: input.attached.take(),
			},
		));
		input.from = input.cursor;
		Ok(())
	}

	fn sample(&mut self, pid: Pid, raw: u64, at: u64) -> crate::Result<()> {
		let flagged = std::mem::take(&mut self.pending_break);
		let mut ticks = raw;
		if let Some((last_pid, last_raw, last)) = self.last {
			let step = (raw + PCR_WRAP - last_raw) % PCR_WRAP;
			let flagged = flagged && !(self.samples.len() == 1 && last_raw == raw);
			if last_pid != pid || splice(step, flagged) {
				self.drain(false, false)?;
				// The packet count at the boundary is known unless the transport lost bytes.
				ticks = match self.samples.is_empty() {
					true => last.ticks,
					false => locate(at, &self.samples).ok_or_else(|| unsupported!("invalid PCR interval"))?,
				}
				.max(self.last_micros.unwrap_or_default() * TICKS_PER_MICRO);
				self.samples.clear();
				self.restarts += 1;
				self.after_loss = true;
			} else {
				ticks = last.ticks + step;
			}
		}

		// A subscriber can start just before wrap, with its first sample just after zero.
		// Choose the next era while no timestamp has been committed, so the opening
		// bytes retain their spacing rather than all extrapolating to zero.
		if self.last_micros.is_none()
			&& let [first] = self.samples.make_contiguous()
			&& let Some((opening, _)) = self.pending.front()
			&& *opening < first.at - PCR_OFFSET
		{
			let back =
				(u128::from(first.at - opening) * u128::from(ticks - first.ticks)).div_ceil(u128::from(at - first.at));
			let eras = back
				.saturating_sub(u128::from(first.ticks))
				.div_ceil(u128::from(PCR_WRAP));
			let lift = eras as u64 * PCR_WRAP;
			first.ticks += lift;
			ticks += lift;
		}
		let sample = Sample { at, ticks };
		self.last = Some((pid, raw, sample));
		self.samples.push_back(sample);
		self.drain(true, false)?;
		if self.samples.len() > 2 {
			self.samples.pop_front();
		}
		Ok(())
	}

	fn drain(&mut self, interpolating: bool, immediate: bool) -> crate::Result<()> {
		let Some((_, _, last)) = self.last else {
			return Ok(());
		};
		while let Some((at, _)) = self.pending.front() {
			work(1);
			if interpolating && !immediate && (self.samples.len() < 2 || *at > last.at - PCR_OFFSET) {
				break;
			}
			let timestamp = self.timestamp(*at)?.ok_or_else(|| unsupported!("missing PCR sample"))?;
			self.make_ready(timestamp)?;
		}
		Ok(())
	}

	fn timestamp(&self, at: u64) -> crate::Result<Option<Duration>> {
		let Some((_, _, last)) = self.last else {
			return Ok(None);
		};
		let ticks = if self.samples.is_empty() {
			last.ticks
		} else {
			locate(at, &self.samples).ok_or_else(|| unsupported!("invalid PCR interval"))?
		};
		let micros = self.last_micros.unwrap_or_default().max(ticks / TICKS_PER_MICRO);
		Ok(Some(Duration::from_micros(micros)))
	}

	fn make_ready(&mut self, timestamp: Duration) -> crate::Result<()> {
		let (_, mut item) = self.pending.pop_front().ok_or_else(|| unsupported!("no pending run"))?;
		self.last_micros = Some(timestamp.as_micros() as u64);
		item.timestamp = timestamp;
		item.provisional = !self.has_rate();
		self.pending_bytes -= item.payload.len() as u64;
		self.ready.push_back(item);
		Ok(())
	}

	fn tables(&mut self, pid: Pid, packet: &[u8; crate::packet::PACKET_SIZE]) {
		if self.declared.is_some() {
			return;
		}
		if pid == Pid::PAT {
			let continuation = self.continuity.packet(packet);
			if let Some(psi::PatUpdate::Changed(pat)) = self.pat.push(packet, continuation, &mut 0) {
				let association = pat.programs.into_iter().find(|program| {
					program.program_number != 0 && self.program.is_none_or(|wanted| wanted == program.program_number)
				});
				if association != self.association {
					self.association = association;
					self.pmt = SectionReassembler::default();
					self.pmt_pcr_pid = None;
				}
			}
		} else if let Some(program) = &self.association
			&& pid == program.pmt_pid
		{
			let mut sections = Vec::new();
			let continuation = self.continuity.packet(packet);
			self.pmt.push(packet, continuation, &mut sections);
			for section in sections {
				if section.first() == Some(&psi::PMT_TABLE_ID)
					&& psi::crc_ok(&section)
					&& let Some(pmt) = Pmt::parse(&section)
					&& pmt.program_number == program.program_number
				{
					self.pmt_pcr_pid = pmt.pcr_pid;
				}
			}
		}
	}
}

#[cfg(test)]
mod test;
