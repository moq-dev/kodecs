//! Recover packet positions on the PCR clock independently of input read boundaries.

use std::collections::VecDeque;

use crate::Pid;
use std::time::Instant;

use super::error::{malformed, unsupported};
use super::health::Continuation;
#[cfg(test)]
use super::mux_rate::PCR_WRAP;
use super::psi::{self, Association};
use crate::Error;
use crate::clock::PCR_OFFSET;
use crate::engine::{BadInterval, Continuity, Follow, Recovery};
use crate::packet::{PatReader, PmtReader, adaptation_valid, discontinuity_indicator, pcr};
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
	tables: Tables,
	// A read may start after its PAT and PMT. Keep its opening packets until the next PMT
	// names the PID, then use the PCRs already in those packets to recover their timing.
	probed: u64,
	probe_loss: bool,
	offset: u64,
	pending_break: bool,
	after_loss: bool,
	// Its samples straddle the pending runs, except at a loss, a restart, or EOF.
	recovery: Recovery,
	pending: VecDeque<(u64, Timed<T>)>,
	ready: VecDeque<Timed<T>>,
	pending_bytes: usize,
	input: VecDeque<Cursor<T>>,
}

fn bad_interval(_: BadInterval) -> Error {
	unsupported!("invalid PCR interval")
}

impl<T> Default for Clock<T> {
	fn default() -> Self {
		Self {
			declared: None,
			program: None,
			tables: Tables::default(),
			probed: 0,
			probe_loss: false,
			offset: 0,
			pending_break: false,
			after_loss: false,
			recovery: Recovery::new(),
			pending: VecDeque::new(),
			ready: VecDeque::new(),
			pending_bytes: 0,
			input: VecDeque::new(),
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
		self.recovery.restarts()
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

	/// Select a PCR PID explicitly, or follow `program` in the tables, or the PAT's first without one.
	/// A `program` the PAT does not list is awaited.
	pub fn declare(&mut self, pid: Option<Pid>, program: Option<u16>) -> crate::Result<()> {
		if pid.is_some_and(|pid| pid == Pid::PAT || pid == Pid::NULL) {
			return Err(unsupported!("invalid MPEG-TS PCR PID"));
		}
		if self.declared != pid || self.program != program {
			self.declared = pid;
			self.program = program;
			self.tables = Tables::default();
		}
		Ok(())
	}

	fn pid(&self) -> Option<Pid> {
		self.declared.or(self.tables.pmt_pcr_pid)
	}

	/// Queue an aligned read. Drain available runs with [`Self::next`] before the next read.
	///
	/// On [`Error::OutOfMemory`], the whole read can be retried.
	/// Without a declared PCR PID, both refuse a PAT giving the program followed an invalid PMT PID.
	pub fn push(&mut self, frame: Input<T>) -> crate::Result<()> {
		let (packets, rest) = frame.payload.as_chunks::<{ crate::packet::PACKET_SIZE }>();
		work(packets.len());
		if packets.is_empty() || !rest.is_empty() || packets.iter().any(|&[sync, ..]| sync != 0x47) {
			return Err(Error::InvalidObject);
		}
		self.input.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
		if !self.recovery.started() && self.pid().is_none() {
			self.probe(packets)?;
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

	fn probe(&mut self, packets: &[crate::packet::TsPacket]) -> crate::Result<()> {
		// Only commit a probe with its input. A later packet can fail after earlier ones
		// have changed both tables, consumed a partial section and advanced the counters.
		// Most reads carry neither table. Only stage them when a packet can change one.
		let mut staged = None;
		let mut probed = self.probed;
		for packet in packets {
			// All inputs contain at least one packet. Limit the byte span so read
			// granularity cannot change whether an otherwise valid stream fits.
			probed = probed.saturating_add(crate::packet::PACKET_SIZE as u64);
			if probed.saturating_sub(self.offset) > STAGING_BYTES_MAX as u64 {
				return Err(Error::MissingClock {
					when: "the MPEG-TS probe budget was exhausted",
				});
			}
			let pid = Pid::of(packet);
			if !staged.as_ref().unwrap_or(&self.tables).follows(pid) {
				continue;
			}
			let tables = match &mut staged {
				Some(tables) => tables,
				None => staged.insert(self.tables.try_clone()?),
			};
			tables.read(self.program, pid, packet)?;
			if tables.pmt_pcr_pid.is_some() {
				break;
			}
		}
		if let Some(tables) = staged {
			self.tables = tables;
		}
		self.probed = probed;
		Ok(())
	}

	/// End the current interpolation interval after dropped packets.
	pub fn loss(&mut self) -> crate::Result<()> {
		if !self.recovery.started() && self.pid().is_none() {
			self.probe_loss = true;
			return Ok(());
		}
		self.gap()
	}

	fn gap(&mut self) -> crate::Result<()> {
		// The byte positions on the two sides of a loss do not share a rate.
		self.drain(false, false)?;
		self.recovery.lose();
		self.after_loss = true;
		Ok(())
	}

	/// Return one run. Immediate mode can release runs before a second PCR arrives.
	pub fn next(&mut self, immediate: bool) -> crate::Result<Option<Timed<T>>> {
		loop {
			if let Some(ready) = self.ready.pop_front() {
				return Ok(Some(ready));
			}
			if !self.recovery.started() && self.pid().is_none() {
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
				if at >= self.probed
					&& self.declared.is_none()
					&& self.tables.follows(pid)
					&& let Err(error) = self.tables.read(self.program, pid, packet)
				{
					// The packets stay on hand.
					self.input.push_front(input);
					return Err(error);
				}
				self.offset = self.offset.saturating_add(crate::packet::PACKET_SIZE as u64);
				if self.pid() == Some(pid) && packet[1] & 0x80 == 0 && adaptation_valid(packet) {
					self.pending_break |= discontinuity_indicator(packet);
					if let Some(raw) = pcr(packet) {
						self.enqueue(&mut input, at)?;
						self.sample(pid, raw, at.saturating_add(PCR_OFFSET))?;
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
		if !self.recovery.started() {
			if self.pid().is_none() {
				return Err(Error::MissingClock { when: "input ended" });
			}
			return Err(unsupported!("no PCR found in the transport stream"));
		}
		self.drain(false, false)
	}

	/// Discard packets that cannot be paced after input ends before the first PCR.
	pub fn discard_unclocked(&mut self) -> bool {
		if self.recovery.started() || self.is_empty() {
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
		if self.recovery.empty() {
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
		self.recovery.has_rate()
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
		let at = end.saturating_sub(payload.len() as u64);
		// A small slice must not pin a large input buffer.
		let payload = if payload.len() < input.payload.len() / 2 {
			bytes::Bytes::copy_from_slice(&payload)
		} else {
			payload
		};
		self.pending_bytes = crate::engine::reserve(self.pending_bytes, payload.len(), STAGING_BYTES_MAX)
			.ok_or(crate::Error::Limit(crate::error::LimitKind::ReleaseClockBuffer))?;
		self.pending.push_back((
			at,
			Timed {
				payload,
				keyframe: input.from == 0 && input.keyframe,
				timestamp: Duration::ZERO,
				arrived: input.arrived,
				read: input.read,
				restart: self.recovery.restarts(),
				after_loss: std::mem::take(&mut self.after_loss),
				provisional: false,
				pcr_pid: self.recovery.pid().map(Pid).or(self.pid()),
				attached: input.attached.take(),
			},
		));
		input.from = input.cursor;
		Ok(())
	}

	fn sample(&mut self, pid: Pid, raw: u64, at: u64) -> crate::Result<()> {
		let flagged = std::mem::take(&mut self.pending_break);
		let follow = self.recovery.follow(pid.as_u16(), raw, flagged);
		if matches!(follow, Follow::Restarts) {
			self.drain(false, false)?;
			self.after_loss = true;
		}
		let opening = self.pending.front().map(|(at, _)| *at);
		self.recovery
			.sample(pid.as_u16(), raw, at, follow, opening)
			.map_err(bad_interval)?;
		self.drain(true, false)?;
		self.recovery.trim();
		Ok(())
	}

	fn drain(&mut self, interpolating: bool, immediate: bool) -> crate::Result<()> {
		while let Some((at, _)) = self.pending.front() {
			work(1);
			if !self.recovery.releases(*at, interpolating, immediate) {
				break;
			}
			let timestamp = self.timestamp(*at)?.ok_or_else(|| unsupported!("missing PCR sample"))?;
			self.make_ready(timestamp)?;
		}
		Ok(())
	}

	fn timestamp(&self, at: u64) -> crate::Result<Option<Duration>> {
		let micros = self.recovery.micros(at).map_err(bad_interval)?;
		Ok(micros.map(Duration::from_micros))
	}

	fn make_ready(&mut self, timestamp: Duration) -> crate::Result<()> {
		let (_, mut item) = self.pending.pop_front().ok_or_else(|| unsupported!("no pending run"))?;
		self.recovery.commit(timestamp.as_micros() as u64);
		item.timestamp = timestamp;
		item.provisional = !self.has_rate();
		self.pending_bytes -= item.payload.len();
		self.ready.push_back(item);
		Ok(())
	}
}

/// Only the PAT and the selected PMT need continuity. A new association starts a fresh PMT chain.
#[derive(Default)]
struct Tables {
	pat_counter: Continuity,
	pmt_counter: Continuity,
	pat: PatReader,
	pmt: PmtReader,
	association: Option<Association>,
	pmt_pcr_pid: Option<Pid>,
}

impl Tables {
	fn try_clone(&self) -> crate::Result<Self> {
		Ok(Self {
			pat: self.pat.try_clone()?,
			pmt: self.pmt.try_clone()?,
			..*self
		})
	}

	fn follows(&self, pid: Pid) -> bool {
		pid == Pid::PAT || self.association.is_some_and(|program| pid == program.pmt_pid)
	}

	/// Commit the counter with the packet so a retry gets the same continuity verdict,
	/// including when the refused packet was itself a duplicate.
	fn read(&mut self, program: Option<u16>, pid: Pid, packet: &[u8; crate::packet::PACKET_SIZE]) -> crate::Result<()> {
		if pid == Pid::PAT {
			let mut counter = self.pat_counter;
			let continuation = Continuation::of(counter.observe(packet).0);
			if let Some(psi::PatUpdate::Changed(pat)) = self.pat.push(packet, continuation, &mut 0)? {
				let association = pat.programs.into_iter().find(|entry| {
					entry.program_number != 0 && program.is_none_or(|wanted| wanted == entry.program_number)
				});
				if let Some(Association { pmt_pid, .. }) = association
					&& (pmt_pid == Pid::PAT || pmt_pid == Pid::NULL)
				{
					self.pat.forget();
					return Err(malformed!("invalid PMT PID {pmt_pid}"));
				}
				if association != self.association {
					self.association = association;
					self.pmt = PmtReader::default();
					self.pmt_counter = Continuity::default();
					self.pmt_pcr_pid = None;
				}
			}
			self.pat_counter = counter;
		} else if let Some(program) = &self.association
			&& pid == program.pmt_pid
		{
			let mut counter = self.pmt_counter;
			let continuation = Continuation::of(counter.observe(packet).0);
			for pmt in self.pmt.read(packet, continuation, &mut 0)? {
				if pmt.program_number == program.program_number {
					self.pmt_pcr_pid = pmt.pcr_pid;
				}
			}
			self.pmt_counter = counter;
		}
		Ok(())
	}
}

#[cfg(test)]
mod test;
