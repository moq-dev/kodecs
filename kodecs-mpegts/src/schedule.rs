//! Lays a TS export's packets onto its PCR grid.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use rustc_hash::FxHashMap;

use crate::Pid;
use crate::health::Continuation;
use crate::packet::PmtReader;
use crate::psi::HOLD;
use crate::work::work;
use crate::write::PCR_INTERVAL;

/// Why the schedule cannot lay a unit onto the grid: the multiplex needs more than the export
/// allows it.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Error {
	/// The grid is occupied or the requested slot exceeds the supported timeline.
	Skip,
	/// A transport packet is truncated, out of sync, on another PID or has an invalid adaptation field.
	Packets,
	/// The mux rate would leave no room for media or exceed the supported output rate.
	MuxRate(u64),
	/// A receiver buffer cannot accept a transport packet or drain its contents.
	Buffer(Pid),
	/// A frame length or timestamp is out of range.
	FrameRange(Pid),
	/// A frame of a placed PES does not fit its decoder buffer.
	Frame {
		/// Elementary PID.
		pid: Pid,
		/// Largest frame size in bytes.
		largest: usize,
		/// Buffer capacity in bytes.
		size: usize,
	},
	/// An access unit does not fit its decoder buffer.
	Unit {
		/// Elementary PID.
		pid: Pid,
		/// Size excluding the PES header, in bytes.
		elementary: usize,
		/// Size including the PES header, in bytes.
		bytes: usize,
		/// Decoder buffer capacity in bytes.
		size: usize,
	},
	/// A unit missed its decode deadline at `rate`, which `delay` would have sent it ahead of.
	Late {
		/// Elementary PID.
		pid: Pid,
		/// Configured bitrate in bits per second.
		rate: u64,
		/// Estimated bitrate needed to meet the deadline.
		needed: u128,
		/// Suggested send-ahead window.
		delay: Duration,
	},
	/// A unit sent as far ahead as its decoder buffer holds missed its decode deadline at `rate`, or a
	/// [placed](Unit::placed) one was still waiting to go out. No delay helps either.
	Rate {
		/// Elementary PID.
		pid: Pid,
		/// Configured bitrate in bits per second.
		rate: u64,
		/// Estimated bitrate needed to keep up.
		needed: u128,
	},
	/// A unit would sit in the receiver for longer than ISO 13818-1 lets it, as one with a corrupt
	/// or hostile timestamp does.
	Hold {
		/// Elementary PID.
		pid: Pid,
		/// The longest any of it waits for its decode time.
		hold: Duration,
		/// The longest its stream may, from its stream type and descriptors.
		limit: Duration,
	},
	/// A unit would wait too long behind its own PID's, however fast the multiplex: one ahead of it is
	/// not to go out until much later, or they come faster than the receiver's buffers take them.
	Blocked(Pid),
	/// A PID would carry both media and tables, whose packets would interrupt one another.
	Shared(Pid),
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Skip => f.write_str("cannot skip to the requested slot"),
			Self::Packets => f.write_str("expected whole, aligned transport packets"),
			Self::MuxRate(rate) => write!(f, "unsupported multiplex rate {rate} bits per second"),
			Self::Buffer(pid) => write!(f, "invalid transport buffer on PID {pid}"),
			Self::FrameRange(pid) => write!(f, "invalid frame timing or size on PID {pid}"),
			Self::Frame { pid, largest, size } => write!(
				f,
				"MPEG-TS PES on PID {pid} holds a {largest}-byte frame, exceeding its {size}-byte decoder buffer"
			),
			Self::Unit {
				pid,
				elementary,
				bytes,
				size,
			} => write!(
				f,
				"MPEG-TS access unit on PID {pid} has {elementary} payload bytes ({bytes} bytes with PES headers), exceeding its {size}-byte decoder buffer"
			),
			Self::Late {
				pid,
				rate,
				needed,
				delay,
			} => write!(
				f,
				"MPEG-TS output missed a decode deadline on PID {pid} at {rate} b/s (estimated needed rate {needed} b/s); raise the delay to {delay:?}, which sends it as far ahead as its decoder buffer holds, or the multiplex rate"
			),
			Self::Rate { pid, rate, needed } => write!(
				f,
				"MPEG-TS output fell behind on PID {pid} at {rate} b/s (estimated needed rate {needed} b/s), which no longer delay makes up; raise the multiplex rate"
			),
			Self::Hold { pid, hold, limit } => write!(
				f,
				"MPEG-TS unit on PID {pid} decodes {hold:?} after it is sent, more than the {limit:?} a receiver holds it"
			),
			Self::Blocked(pid) => write!(
				f,
				"MPEG-TS unit on PID {pid} is held up by those ahead of it on the PID for too long to go out in time"
			),
			Self::Shared(pid) => write!(f, "PID {pid} already carries media or other tables"),
		}
	}
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// Grid slots per second, so a multiplex rate in bits per second is also the per-slot
/// allowance in [`PACKET`] units.
const SLOTS_PER_SECOND: u64 = (Duration::from_secs(1).as_nanos() / PCR_INTERVAL.as_nanos()) as u64;
const _: () = assert!(
	Duration::from_secs(1)
		.as_nanos()
		.is_multiple_of(PCR_INTERVAL.as_nanos())
);
/// The longest TR 101 290 allows between copies of each PAT and PMT section.
const TABLE_LIMIT: Duration = Duration::from_millis(500);
/// How often the grid repeats the program tables on its own ([`Schedule::repeat`]): a fifth of
/// [`TABLE_LIMIT`], so neither a busy slot nor a lull in the copies the media leads stretches the
/// gap past it.
const TABLE_REPEAT: Duration = Duration::from_millis(100);
/// [`TABLE_REPEAT`] in grid slots.
const REPEAT_SLOTS: u128 = TABLE_REPEAT.as_nanos() / PCR_INTERVAL.as_nanos();
const _: () = assert!(TABLE_REPEAT.as_nanos().is_multiple_of(PCR_INTERVAL.as_nanos()));
/// The slots from one copy to the next the grid allows for without adding its own, when that one is
/// due by then: a period short of [`TABLE_LIMIT`], since a copy may take one to go out.
const REPEAT_WAIT: u128 = TABLE_LIMIT.saturating_sub(TABLE_REPEAT).as_nanos() / PCR_INTERVAL.as_nanos();
/// The slots after a copy the grid waits for one already free to go out, which may stand behind a
/// backlog for as long as its send-ahead: three of the five periods [`TABLE_LIMIT`] allows.
const REPEAT_FREE: u128 = 3 * REPEAT_SLOTS;
/// One packet in bits per second of slots: `rate` bits per second fills slot `index` up to
/// `index * rate / PACKET` packets since the start of the timeline, so no slot rounds on
/// its own.
pub const PACKET: u64 = crate::packet::PACKET_SIZE as u64 * 8 * SLOTS_PER_SECOND;
/// Maximum output bitrate supported by the multiplex scheduler.
pub const MAX_MUX_RATE: u64 = 1_000_000_000;

fn check_rate(rate: Option<u64>) -> Result<()> {
	if let Some(rate) = rate
		&& !(PACKET + 1..=MAX_MUX_RATE).contains(&rate)
	{
		return Err(Error::MuxRate(rate));
	}
	Ok(())
}

fn aligned(packets: &[u8]) -> Result<()> {
	let (packets, tail) = packets.as_chunks::<{ crate::packet::PACKET_SIZE }>();
	if !tail.is_empty()
		|| packets
			.iter()
			.any(|p| p[0] != 0x47 || !crate::packet::adaptation_valid(p))
	{
		return Err(Error::Packets);
	}
	Ok(())
}

/// The most of a packet a decoder buffer can receive: everything after its 4-byte header.
pub const PAYLOAD: usize = crate::packet::PACKET_SIZE - 4;
/// How many empty slots to lay at most before the next packets: one second's worth. Past
/// this the media had an outage rather than a coarse cadence, and a dense clock history for
/// a span that carried no bytes only stalls anything pacing on the asserted values.
const BACKFILL: u128 = 40;
/// The longest a transport buffer may go without emptying (H.222.0 (08/2023) 2.4.2.7).
const TB_EMPTY: Duration = Duration::from_secs(1);
/// How many slots after the one its first program tables finish in a timeline that
/// [opens](Schedule::open) holds what a reader places on the program clock. The reader learns
/// the clock PID from the PMT, so it times nothing by the PCR opening their slot; the next
/// slot's PCR is the first it reads, and the one after closes the first interval, which it
/// needs to place a section or whole PES.
const OPENING: u128 = 2;
/// One tick of the system clock, in whole nanoseconds rounded up.
const TICK: i128 = 1_000_000_000_u128.div_ceil(SYSTEM_CLOCK) as i128;
/// The system clock in Hz, the unit of a PCR.
const SYSTEM_CLOCK: u128 = 27_000_000;
/// A PCR wraps at 2^33 ticks of 90 kHz, each 300 ticks of the system clock.
const PCR_WRAP: u128 = (1 << 33) * 300;

/// The grid slot a unit whose last byte has to arrive by `by` must be sent by: the
/// slot's bytes are timed up to its boundary.
pub fn slot(by: Duration) -> u128 {
	slot_at(by.as_nanos())
}

/// [`slot`] of a time in nanoseconds on the schedule's timeline.
#[expect(clippy::arithmetic_side_effects, reason = "the PCR interval is a positive constant")]
fn slot_at(nanos: u128) -> u128 {
	nanos / PCR_INTERVAL.as_nanos()
}

/// `nanos` as a [`Duration`], or the longest where it overflows one.
fn duration(nanos: u128) -> Duration {
	const SECOND: u128 = Duration::from_secs(1).as_nanos();
	match u64::try_from(nanos / SECOND) {
		Ok(secs) => Duration::new(secs, (nanos % SECOND) as u32),
		Err(_) => Duration::MAX,
	}
}

/// How many slots ahead of its due slot a unit on a PID with `buffer` may go out, within a
/// `window` of slots: as far as its decoder buffer reaches, or only the slot before its own
/// where no decoder buffer bounds it.
pub fn ahead(buffer: Option<&Buffer>, window: u128) -> u128 {
	match buffer {
		Some(buffer) if buffer.size.is_some() => window.min(slot(buffer.reach)),
		_ => 1,
	}
}

/// One slot in system clock ticks.
const SLOT_TICKS: u128 = PCR_INTERVAL.as_nanos() * SYSTEM_CLOCK / 1_000_000_000;

/// The most a unit may decode before the media's zero, as a group's leading frames do at a
/// timeline's start.
pub const LEAD: Duration = Duration::from_secs(2);

/// How far the timeline of a schedule sending up to `window` ahead runs ahead of the media's
/// ([`Schedule::origin`]): past [`LEAD`] by the window and the slot a PCR opens behind its
/// boundary, so a unit decoding that early still goes out as far ahead as the window lets it.
/// Whole seconds, so every timescale counts it exactly and slots and the table repeat periods
/// they open keep their place on the media's timeline.
fn origin(window: Duration) -> Duration {
	const _: () = assert!(1_000_000_000_u128.is_multiple_of(TABLE_REPEAT.as_nanos()));
	let lead = LEAD.saturating_add(window).saturating_add(PCR_INTERVAL);
	Duration::from_secs(lead.as_secs().saturating_add(u64::from(lead.subsec_nanos() > 0)))
}

/// The PCR, in system clock ticks on the schedule's timeline, that opens slot `index`: one slot
/// behind its boundary, so the slot's bytes are timed up to that boundary. It backs off through
/// the 33-bit wrap rather than saturating, since the wire field is a circular clock.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "the slot is reduced to one PCR period before scaling"
)]
fn grid_pcr(index: u128) -> u128 {
	(index % PCR_WRAP * SLOT_TICKS + PCR_WRAP - SLOT_TICKS) % PCR_WRAP
}

/// One packet in bits.
const BITS: u128 = crate::packet::PACKET_SIZE as u128 * 8;

/// A multiplex rate and where its packets count from.
///
/// A rate laid from the start of the timeline, or after unpadded slots, counts from slot zero, so
/// how many packets a slot carries and the PCR it opens with are functions of the slot alone and
/// every exporter of a broadcast lays them alike. A rate that takes over from another counts on
/// from where that one's last byte ends, so every byte keeps one clock across the change and each
/// PCR stays the time of its reference byte: counted from slot zero instead, the new rate's lattice
/// would start its first slot up to a packet off the old one's. Exporters then lay slots alike
/// only when they saw the same rate history: one that joins after the change counts from slot
/// zero, at a different packet phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
	/// In bits per second.
	rate: u64,
	/// The first slot laid at the rate.
	from: u128,
	/// When that slot's first byte goes out, in nanoseconds on the schedule's timeline times the
	/// rate, so a count from the media's zero starts on its exact packet phase.
	at: u128,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "the grid spans Duration nanoseconds and a positive rate at most MAX_MUX_RATE, scaled in u128"
)]
impl Pace {
	/// Multiplex rate in bits per second.
	pub fn rate(&self) -> u64 {
		self.rate
	}
	/// `rate` counted from the start of a timeline `origin` ahead of the media's
	/// ([`Schedule::origin`]), its packets falling where a count from the media's zero puts them,
	/// so the output from the media's zero on is the same whatever the origin.
	fn new(rate: u64, origin: Duration) -> Self {
		Self {
			rate,
			from: 0,
			at: origin.as_nanos() * u128::from(rate) % (BITS * 1_000_000_000),
		}
	}

	/// `rate` taking over from this one at slot `from`, its first byte where this one's last ends.
	fn then(self, rate: u64, from: u128) -> Self {
		Self {
			rate,
			from,
			at: self.opens_at(from) * u128::from(rate),
		}
	}

	/// How many packets the rate carries from [`Self::from`] up to slot `index`'s boundary.
	fn before(&self, index: u128) -> u128 {
		match index.checked_sub(self.from) {
			None | Some(0) => 0,
			Some(_) => {
				(index * PCR_INTERVAL.as_nanos() * u128::from(self.rate)).saturating_sub(self.at)
					/ (BITS * 1_000_000_000)
			}
		}
	}

	/// When the rate's `packet`th packet from [`Self::from`] starts, in nanoseconds.
	// Inlined into `Schedule::padded`, its checked multiplications make LLVM 22 emit wrong code for
	// aarch64 at opt-level 3: https://github.com/moq-dev/kodecs/issues/532.
	#[cfg_attr(target_arch = "aarch64", inline(never))]
	fn time(&self, packet: u128) -> u128 {
		(self.at + packet * BITS * 1_000_000_000) / u128::from(self.rate)
	}

	/// The first of the rate's packets from [`Self::from`] that starts at or after `time`, in
	/// nanoseconds: the inverse of [`Self::time`].
	fn packet_at(&self, time: u128) -> u128 {
		(time * u128::from(self.rate))
			.saturating_sub(self.at)
			.div_ceil(BITS * 1_000_000_000)
	}

	/// When slot `index`'s first byte goes out, before backing off one slot like its PCR.
	pub fn opens(&self, index: u128) -> Duration {
		duration(self.opens_at(index))
	}

	/// [`Self::opens`], in nanoseconds.
	fn opens_at(&self, index: u128) -> u128 {
		self.time(self.before(index.min(slot(Duration::MAX))))
	}

	/// An offset that keeps slot `index`'s byte-timed start at or after its settlement: its first
	/// byte trails its boundary by less than a packet at the rate, or for the first slot, by less
	/// than one at the rate it took over from.
	pub fn hold(&self, index: u128) -> Duration {
		let packet = (BITS * 1_000_000_000).div_ceil(u128::from(self.rate));
		duration(match index == self.from {
			true => packet.max((self.from * PCR_INTERVAL.as_nanos()).saturating_sub(self.at / u128::from(self.rate))),
			false => packet,
		})
	}

	/// The PCR that opens slot `index` marks [`crate::clock::PCR_OFFSET`], one slot behind like
	/// [`grid_pcr`], in one rounding from the exact packet time.
	fn pcr(&self, index: u128) -> u128 {
		let rate = u128::from(self.rate);
		// The system clock is 27 ticks a microsecond.
		let bits = self.before(index) * BITS + u128::from(crate::clock::PCR_OFFSET) * 8;
		let nanos = self.at + bits * 1_000_000_000;
		let at = (nanos / 1_000 * 27 + nanos % 1_000 * 27 / 1_000) / rate;
		(at % PCR_WRAP + PCR_WRAP - SLOT_TICKS) % PCR_WRAP
	}
}
const _: () = assert!(SYSTEM_CLOCK * 1_000 == 27 * 1_000_000_000);

/// A PID's buffers in a receiver, as the schedule respects them (ISO 13818-1 2.4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Buffer {
	/// How fast the receiver's transport buffer drains whole packets, Rx, in bits per second.
	pub rate: u64,
	/// For video, how fast MB passes payload on into EB, Rbx, in bits per second (ISO
	/// 13818-1 2.14.3.1). `None` where the transport buffer feeds the decoder buffer directly.
	pub leak: Option<u64>,
	/// The decoder buffer (EB for video, B for audio) in bytes, which a unit fills from its
	/// first packet until it decodes. `None` bounds nothing, so the PID's units go out only
	/// in the slot before their own.
	pub size: Option<usize>,
	/// The transport buffer in bytes: 512 (ISO 13818-1 2.4.2.3), 480 for teletext (ETSI EN
	/// 300 472 5).
	pub transport: usize,
	/// How far ahead of its decode time the decoder buffer holds a unit: its size over the
	/// rate it fills at. Sending further ahead only adds latency.
	pub reach: Duration,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "fixed packet lengths and bounded slot times are widened before scaling by a positive leak rate"
)]
impl Buffer {
	/// The program tables' (ISO 13818-1 2.4.2.3, Rxsys).
	pub const SYSTEM: Self = Self::new(1_000_000);

	/// A 512-byte transport buffer that drains at `rate` bits per second, with no decoder
	/// buffer to bound what follows it.
	pub const fn new(rate: u64) -> Self {
		Self {
			rate,
			leak: None,
			size: None,
			transport: 512,
			reach: Duration::ZERO,
		}
	}

	/// Pass video payload on into the decoder buffer at `leak` bits per second ([`Self::leak`]).
	pub const fn with_leak(mut self, leak: u64) -> Self {
		self.leak = Some(leak);
		self
	}

	/// Bound units by a decoder buffer of `size` bytes, which holds one up to `reach` ahead of
	/// its decode time ([`Self::size`] and [`Self::reach`]).
	pub const fn with_decoder(mut self, size: usize, reach: Duration) -> Self {
		self.size = Some(size);
		self.reach = reach;
		self
	}

	/// Hold a transport buffer of `transport` bytes ([`Self::transport`]).
	pub const fn with_transport(mut self, transport: usize) -> Self {
		self.transport = transport;
		self
	}

	/// How long the receiver takes to pass one packet on into the decoder buffer: through the
	/// transport buffer at Rx and, for video, its payload through MB at Rbx, which overlap.
	pub fn drain(&self) -> Duration {
		let through = |bytes: usize, rate: u64| Duration::from_nanos(bytes as u64 * 8_000_000_000 / rate.max(1));
		let transport = through(crate::packet::PACKET_SIZE, self.rate);
		self.leak
			.map_or(transport, |leak| transport.max(through(PAYLOAD, leak)))
	}

	/// How long the transport buffer takes to pass one packet on at Rx, in nanoseconds.
	fn passes(&self) -> u128 {
		(BITS * 1_000_000_000).div_ceil(u128::from(self.rate))
	}

	/// How long a full transport buffer takes to drain at Rx, in nanoseconds. Rounded down where
	/// [`Self::passes`] rounds up, so a packet fits an empty one only where this is no less.
	fn capacity(&self) -> u128 {
		self.transport as u128 * 8 * 1_000_000_000 / u128::from(self.rate)
	}

	/// The media packets slot `index` may carry on the PID unpadded: what its transport buffer
	/// passes on at Rx, less the slot's `clock` packet when it rides the PID, and for video no
	/// more payload than MB passes on at Rbx. Both count from the start of the timeline, so
	/// no slot rounds on its own. At least one, or a PID too slow for both the clock packet and
	/// one of its own would never finish a unit.
	fn per_slot(&self, index: u128, clock: bool) -> usize {
		let through = |rate: u64, bytes: usize| {
			// Only the change in the fractional part depends on the slot index.
			let denominator = bytes as u128 * 8_000_000_000;
			let per = u128::from(rate) * PCR_INTERVAL.as_nanos();
			let before = |index: u128| (index % denominator) * (per % denominator) % denominator;
			(before(index) + per) / denominator
		};
		let packets = through(self.rate, crate::packet::PACKET_SIZE).saturating_sub(u128::from(clock));
		let packets = self.leak.map_or(packets, |leak| packets.min(through(leak, PAYLOAD)));
		packets.max(1) as usize
	}
}

/// Bsys in bytes: the main buffer TBsys passes the program's system packets on into (ISO
/// 13818-1 2.4.2.3).
const BSYS: u128 = 1536;

/// Rsys, how fast a receiver removes system data from Bsys at multiplex `rate`, in bits per
/// second (ISO 13818-1 2.4.2.3, equation 2-7).
fn system_rate(rate: u64) -> u128 {
	(u128::from(rate) / 500).max(80_000)
}

/// The last transport arrival and the decoder removal, on the schedule's timeline
/// ([`Schedule::origin`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
	/// When the last packet must enter the transport buffer.
	pub by: Duration,
	/// When the decoder removes this unit.
	pub decode: Duration,
}

/// A frame of a PES that packs several, which leaves the decoder buffer on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
	/// When the decoder removes it, on the schedule's timeline ([`Schedule::origin`]).
	pub decode: Duration,
	/// Its elementary bytes.
	pub bytes: usize,
}

/// Whole TS packets to queue together ([`Schedule::push`]): an access unit, a PES that packs
/// several, or a section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
	pid: Pid,
	due: Due,
	packets: Vec<u8>,
	prefix: usize,
	keyframe: bool,
	frames: Vec<Frame>,
}

/// When a [`Unit`] goes out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Due {
	/// Any time that meets the deadline.
	By(Timing),
	/// Its first byte `at` a time, and never earlier.
	At { at: Duration, decode: Duration },
}

impl Unit {
	/// `packets`, all on `pid`, with their exact transport deadline and decoder removal time.
	pub fn new(pid: Pid, timing: Timing, packets: Vec<u8>) -> Self {
		Self::due(pid, Due::By(timing), packets)
	}

	/// A PES or section on `pid` whose first byte goes out `at` that time on the schedule's
	/// timeline, never earlier, with its TS header just before it. Once begun, only the PID's
	/// decoder buffer reads `decode`: the unit yields to those due before it decodes, so a large
	/// one, such as a whole picture, shares the multiplex rather than holding it from placement
	/// until its last byte. [`Schedule::push`] refuses it if its own PID holds it up for longer than
	/// the send-ahead window, or a second if that is longer ([`Error::Blocked`]). A multiplex rate too
	/// low to begin it within as long again fails the export ([`Error::Rate`]).
	pub fn placed(pid: Pid, at: Duration, decode: Duration, packets: Vec<u8>) -> Self {
		Self::due(pid, Due::At { at, decode }, packets)
	}

	fn due(pid: Pid, due: Due, packets: Vec<u8>) -> Self {
		Self {
			pid,
			due,
			packets,
			prefix: 0,
			keyframe: false,
			frames: Vec::new(),
		}
	}

	/// Send `prefix` payload bytes (the section pointer field) before the byte a
	/// [placed](Self::placed) unit is timed by. [`Schedule::push`] refuses one on any other.
	pub fn with_prefix(mut self, prefix: usize) -> Self {
		self.prefix = prefix;
		self
	}

	/// Whether the unit is a keyframe.
	pub fn with_keyframe(mut self, keyframe: bool) -> Self {
		self.keyframe = keyframe;
		self
	}

	/// List the frames of a PES that packs several, in decode order, which leave the decoder
	/// buffer one by one. The first decodes when the unit does.
	pub fn with_frames(mut self, frames: Vec<Frame>) -> Self {
		self.frames = frames;
		self
	}
}

/// [`Timing`] in nanoseconds, which the grid's arithmetic scales in `u128`.
#[derive(Clone, Copy)]
struct Nanos {
	by: u128,
	decode: u128,
}

/// One version of the program tables. A copy that has to go out carries the version it was led
/// with ([`Schedule::lead`]), and the grid repeats the last one put in force.
#[derive(Debug, PartialEq, Eq)]
pub struct Psi {
	packets: Bytes,
	flagged: Option<Bytes>,
	clock: Pid,
	/// The PIDs of its packets, which all enter TBsys.
	pids: Vec<Pid>,
	/// The streams its PMTs list whose data a receiver holds for longer than [`HOLD`].
	holds: Vec<(Pid, Duration)>,
}

impl Psi {
	/// The tables `packets` carry (the PAT, then the PMT), naming `clock` as the program clock's PID.
	pub fn new(packets: Vec<u8>, clock: Pid) -> Result<Self> {
		aligned(&packets)?;
		let mut pids: Vec<Pid> = Vec::new();
		let mut readers: BTreeMap<Pid, PmtReader> = BTreeMap::new();
		let mut holds = Vec::new();
		for packet in packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0 {
			let pid = pid(packet);
			if !pids.contains(&pid) {
				pids.push(pid);
			}
			// The packets are numbered only as they go out, so their counters say nothing here.
			let reader = readers.entry(pid).or_default();
			for pmt in reader.push(packet, Continuation::Contiguous, &mut 0) {
				let streams = pmt.streams.iter().map(|es| (es.pid, es.hold()));
				holds.extend(streams.filter(|&(_, hold)| hold > HOLD));
			}
		}
		if pids.is_empty() {
			return Err(Error::Packets);
		}
		Ok(Self {
			packets: packets.into(),
			flagged: None,
			clock,
			pids,
			holds,
		})
	}

	/// The longest a receiver may hold the data of the stream on `pid` before decoding it.
	fn hold(&self, pid: Pid) -> Duration {
		let listed = self.holds.iter().filter(|(listed, _)| *listed == pid);
		listed.map(|&(_, hold)| hold).max().unwrap_or(HOLD)
	}

	/// Send `packets`, the same tables on the same PIDs flagging a break, as their first copy: the one
	/// after a switch to another identity. Lead clones of one [`Arc`], as each new one flags its own.
	pub fn with_break(mut self, packets: Vec<u8>) -> Result<Self> {
		aligned(&packets)?;
		let mut whole = packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0.iter();
		if packets.is_empty() || whole.any(|packet| !self.pids.contains(&pid(packet))) {
			return Err(Error::Packets);
		}
		self.flagged = Some(packets.into());
		Ok(self)
	}

	/// The PID every slot's clock rides once they have gone out.
	pub fn clock(&self) -> Pid {
		self.clock
	}
}

/// Program tables to go out ahead of the next unit pushed ([`Schedule::lead`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tables {
	/// The version to send.
	pub psi: Arc<Psi>,
	/// The multiplex rate from the slot after the one they finish in.
	pub rate: Option<u64>,
	/// The PIDs they list that the tables before them did not. Their units wait for them, and
	/// so does the unit they lead.
	pub added: Vec<Pid>,
}

impl Tables {
	/// A copy of `psi` that lists no new PID and leaves the output padded to `rate`.
	pub fn new(psi: Arc<Psi>, rate: Option<u64>) -> Self {
		Self {
			psi,
			rate,
			added: Vec::new(),
		}
	}
}

/// An SI table's PID and table ID.
pub type SiKey = (Pid, u8);

/// One version of an SI table ([`Schedule::set_si`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Si {
	/// Its sections' packets.
	pub packets: Vec<u8>,
	/// How often a copy goes out while media does, in whole slots and at least one: half the table's
	/// limit keeps two inside it. `None` sends each version once, as for a clock, whose old value says nothing.
	pub period: Option<Duration>,
}

impl Si {
	/// The table `packets` carry, a copy of it going out every `period`.
	pub fn new(packets: Vec<u8>, period: Duration) -> Self {
		Self {
			packets,
			period: Some(period),
		}
	}

	/// The table `packets` carry, sent once.
	pub fn once(packets: Vec<u8>) -> Self {
		Self { packets, period: None }
	}
}

/// Where the program tables stand on the wire.
#[derive(Default)]
struct PsiState {
	/// The version in force, which the grid repeats.
	wire: Option<Arc<Psi>>,
	/// The last version led: another copy of it flags no break.
	led: Option<Arc<Psi>>,
	/// The slot the last copy began in.
	began: Option<u128>,
	/// The [`TABLE_REPEAT`] period of the last copy, or of one that stood for a copy still in Bsys.
	period: Option<u128>,
	/// The last unflagged version to go out whole, and until when the receiver holds it: another copy
	/// of it before then adds nothing.
	held: Option<(Arc<Psi>, i128)>,
	/// The PIDs of every version in force or still to go out, which share TBsys.
	pids: Vec<Pid>,
}

/// Where an SI table stands on the wire.
#[derive(Default)]
struct SiState {
	/// In slots, `None` for a table sent once.
	period: Option<u128>,
	/// The version in force.
	wire: Option<Bytes>,
	/// Those to follow it, each from a slot on.
	next: VecDeque<(u128, Bytes)>,
	/// The slot the last copy of the version in force began in.
	began: Option<u128>,
}

/// Whole packets still to go out: an access unit, or a copy of tables.
struct Queued<T> {
	/// Counts up with each one queued.
	seq: u64,
	/// The lane it rides, whose buffers bound it: its elementary stream or SI table's PID, or the
	/// PAT's for the program tables.
	pid: Pid,
	/// The coarse deadline used by release windows and unpadded admission.
	due: u128,
	timing: Nanos,
	/// The soonest deadline of those that wait for it, which it goes out by too.
	behind: u128,
	/// The slot after the unit pushed before it, which it may go out from even without a
	/// window: nothing pushed later can be due sooner.
	start: u128,
	packets: Bytes,
	/// Packets already laid out.
	sent: usize,
	keyframe: bool,
	/// It was pushed after its due slot went out, so it goes out as soon as it can.
	late: bool,
	/// The first byte's placement in nanoseconds and payload prefix (the section pointer field).
	/// It keeps no deadline of ours: it goes out as soon after as the buffers let it.
	place: Option<(u128, usize)>,
	/// When it has to have begun, if it is placed: past that the multiplex takes its PID's units
	/// slower than they come.
	begin: u128,
	/// The packets pushed on its PID through it, and the bytes in them past the PES headers.
	through: (u64, u64),
	/// Its bytes in the PID's decoder buffer, until it decodes.
	held: usize,
	/// The decode time and bytes of each frame of a PES that packs several, which leave the
	/// decoder buffer one by one; empty for a PES of one frame, which leaves at once.
	frames: Vec<(u128, usize)>,
	/// The copy of tables it is, if not an access unit.
	copy: Option<Copy>,
	/// The payload of the frames it carries, counted once it has gone out.
	completions: Vec<T>,
}

/// A copy of tables.
enum Copy {
	/// The program tables, ahead of what waits for them ([`Schedule::lead`]).
	Led(Led),
	/// The program tables in force, which the grid repeats ([`Schedule::repeat`]).
	Grid(Arc<Psi>),
	/// The SI table in force.
	Si(SiKey),
}

/// Program tables that put themselves in force once they have gone out ([`Tables`]).
struct Led {
	psi: Arc<Psi>,
	/// These are the packets flagging a break.
	flagged: bool,
	rate: Option<u64>,
	/// The PIDs whose units, pushed after them, wait for them.
	holds: Vec<Pid>,
	/// The first slot they may go out in: the unit they lead's, or that of one behind them.
	from: u128,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "sent advances only through whole queued packets and frame removals partition the elementary payload"
)]
impl<T> Queued<T> {
	fn count(&self) -> usize {
		self.packets.len() / crate::packet::PACKET_SIZE
	}

	/// A grid copy not yet begun, which goes out in whichever slot is laid next and so keeps no
	/// slot going on its own.
	fn idle(&self) -> bool {
		self.sent == 0 && matches!(self.copy, Some(Copy::Grid(_) | Copy::Si(_)))
	}

	/// The version of the program tables it is a copy of.
	fn psi(&self) -> Option<&Arc<Psi>> {
		match &self.copy {
			Some(Copy::Led(led)) => Some(&led.psi),
			Some(Copy::Grid(psi)) => Some(psi),
			Some(Copy::Si(_)) | None => None,
		}
	}

	fn led(&self) -> Option<&Led> {
		match &self.copy {
			Some(Copy::Led(led)) => Some(led),
			_ => None,
		}
	}

	fn led_mut(&mut self) -> Option<&mut Led> {
		match &mut self.copy {
			Some(Copy::Led(led)) => Some(led),
			_ => None,
		}
	}

	/// The slot it goes out by, sooner than its own where something due sooner waits for it.
	fn needed(&self) -> u128 {
		self.due.min(slot_at(self.behind))
	}

	/// When its last bytes leave the decoder buffer.
	fn last_decode(&self) -> u128 {
		self.frames.last().map_or(self.timing.decode, |&(decode, _)| decode)
	}

	/// When the decoder removes the frame that packet `index` starts in: a frame needs only its
	/// own bytes in the decoder buffer when it decodes, so a PES that packs several frames is not
	/// due whole by its first frame's decode time.
	fn decode_at(&self, index: usize) -> u128 {
		if self.frames.is_empty() {
			return self.timing.decode;
		}
		work(index);
		let before: usize = self.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0[..index]
			.iter()
			.map(|packet| payload(packet).len())
			.sum();
		let mut end = 0;
		for &(decode, bytes) in &self.frames {
			end += bytes;
			if before < end {
				return decode;
			}
		}
		self.last_decode()
	}

	/// When packet `index` has to be in the transport buffer: [`Self::timing`]'s `by`, moved on
	/// by how much later its frame decodes than the first.
	fn by_at(&self, index: usize) -> u128 {
		self.timing.by + (self.decode_at(index) - self.timing.decode)
	}

	/// When its next packet is due among those of other lanes. Tables begun finish first, or a
	/// backlog due sooner would come between a PAT and its PMT.
	fn turn(&self) -> u128 {
		if self.psi().is_some() && self.sent > 0 {
			return 0;
		}
		let begin = if self.sent == 0 { self.begin } else { u128::MAX };
		self.by_at(self.sent).min(self.behind).min(begin)
	}

	/// When each of its frames leaves the decoder buffer, with the bytes it takes: all it
	/// holds, for a unit of one frame.
	fn frames(&self) -> impl Iterator<Item = (u128, usize)> + '_ {
		let single = self.frames.is_empty().then_some((self.timing.decode, usize::MAX));
		self.frames.iter().copied().chain(single)
	}

	/// What it leaves in the decoder buffer once sent: each frame's PID, decode time and
	/// bytes, of the bytes it holds, which the frames decoded already have taken first.
	fn leaving(&self) -> Vec<(Pid, u128, usize)> {
		let mut held = self.held;
		let mut out: Vec<_> = self.frames().collect();
		for (_, bytes) in out.iter_mut().rev() {
			*bytes = (*bytes).min(held);
			held -= *bytes;
		}
		out.into_iter()
			.filter(|&(_, bytes)| bytes > 0)
			.map(|(decode, bytes)| (self.pid, decode, bytes))
			.collect()
	}

	fn remaining(&self) -> usize {
		self.count() - self.sent
	}

	/// The caller's data, once its last packet is out.
	fn completed(&mut self) -> Vec<T> {
		match self.remaining() {
			0 => std::mem::take(&mut self.completions),
			_ => Vec::new(),
		}
	}

	/// The size of the decoder buffer it fills in `buffer`, which tables have none of: the rest of an
	/// SI copy may still go out on a PID that a stream takes over.
	fn decoder(&self, buffer: Option<Buffer>) -> Option<usize> {
		buffer.filter(|_| self.copy.is_none()).and_then(|buffer| buffer.size)
	}

	/// Whether it has a deadline to miss. Tables have none: a unit that waits for them has.
	fn bound(&self) -> bool {
		!self.late && self.place.is_none() && self.copy.is_none()
	}
}

/// How soon what was pushed on a PID can have passed through the receiver's buffers, were nothing else
/// in its way.
#[derive(Default)]
struct Passing {
	/// When every unit has been released.
	released: u128,
	/// When the last is due.
	by: u128,
	/// When the last has gone through, and what comes next fits the decoder buffer.
	opens: u128,
	/// The packets pushed, and the bytes in them past the PES headers.
	packets: u64,
	elementary: u64,
	/// What the decoder buffer holds by then: each frame's decode time and bytes, the first on top.
	decoding: BinaryHeap<Reverse<(u128, usize)>>,
	held: usize,
}

impl Passing {
	/// When the decoder buffer has `room` for more, however much of it is on its way there by `now`.
	#[expect(clippy::arithmetic_side_effects, reason = "it holds the bytes of its frames")]
	fn room(&mut self, buffer: Option<Buffer>, now: u128, room: usize) -> u128 {
		let size = buffer.and_then(|buffer| buffer.size).unwrap_or(usize::MAX);
		while let Some(&Reverse((decode, bytes))) = self.decoding.peek()
			&& (self.held > size.saturating_sub(room) || decode <= now)
		{
			self.decoding.pop();
			self.held -= bytes;
			self.opens = self.opens.max(decode);
		}
		self.opens
	}
}

/// How long `packets` with `elementary` bytes past their PES headers take to pass through `buffer`, or
/// through the multiplex at `rate` without one.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "rates are positive, and products fit u128"
)]
fn passes(buffer: Option<Buffer>, rate: Option<u64>, packets: u64, elementary: u64) -> u128 {
	let takes = |bytes: u128, rate: Option<u64>| rate.map_or(0, |rate| bytes * 8_000_000_000 / u128::from(rate));
	let transport = buffer.map(|buffer| buffer.rate).or(rate);
	let leak = buffer.and_then(|buffer| buffer.leak);
	takes(u128::from(packets) * crate::packet::PACKET_SIZE as u128, transport).max(takes(elementary.into(), leak))
}

/// Where a slot has reached in one lane: the unit at `at` is its next, once those before it have
/// gone out whole.
struct Head {
	pid: Pid,
	at: usize,
	/// What the lane's packets are held to, and the transport buffer they enter.
	buffer: Option<Buffer>,
	transport: Pid,
}

/// Have the last of `earlier` on, back to front, go out in time for what waits for them, which may go
/// out from slot `from` and is due by `by`.
fn hurry<'a, T: 'a>(earlier: impl DoubleEndedIterator<Item = &'a mut Queued<T>>, from: u128, by: u128) {
	for unit in earlier.rev() {
		// Those before it already go out in time for it.
		if unit.behind <= by && unit.led().is_none_or(|led| led.from <= from) {
			break;
		}
		unit.behind = unit.behind.min(by);
		if let Some(led) = unit.led_mut() {
			led.from = led.from.min(from);
		}
	}
}

/// The longest a decoder buffer of `size` holds any byte of a unit that arrives `from` a time on and
/// decodes at `decode`, or packs `frames`. Those the buffer has no room for yet arrive only as the
/// ones before them leave it.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "frames are sorted, their sizes add up to at most the packets' and the first held is never past the last"
)]
fn longest(from: u128, decode: u128, frames: &[(u128, usize)], size: Option<usize>) -> u128 {
	let mut longest = decode.saturating_sub(from);
	let (mut arrived, mut first, mut held) = (from, 0, 0);
	for &(decode, bytes) in frames {
		held += bytes;
		while size.is_some_and(|size| held > size) {
			held -= frames[first].1;
			arrived = arrived.max(frames[first].0);
			first += 1;
		}
		longest = longest.max(decode.saturating_sub(arrived));
	}
	longest
}

/// The soonest deadline of `units` and of what waits for them.
fn soonest<'a, T: 'a>(units: impl Iterator<Item = &'a Queued<T>>) -> u128 {
	units
		.map(|unit| unit.timing.by.min(unit.behind))
		.min()
		.unwrap_or(u128::MAX)
}

/// How often a table due `every` so long repeats, in slots.
fn period(every: Duration) -> u128 {
	slot(every).max(1)
}

/// Whether any of the whole `packets` is on another PID than `pid`.
fn on_other(packets: &[u8], pid: Pid) -> bool {
	let mut packets = packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0.iter();
	packets.any(|packet| self::pid(packet) != pid)
}

#[expect(
	clippy::indexing_slicing,
	reason = "only aligned runs and whole clock packets supply a PID"
)]
fn pid(packet: &[u8]) -> Pid {
	Pid::field([packet[1], packet[2]])
}

fn payload(packet: &[u8]) -> &[u8] {
	let [_, _, _, flags, len, ..] = packet else {
		return &[];
	};
	if flags & 0x10 == 0 {
		return &[];
	}
	let start = if flags & 0x20 != 0 { 5 + usize::from(*len) } else { 4 };
	packet.get(start..).unwrap_or_default()
}

/// The bytes of a packet that the multiplex buffer passes into the elementary buffer.
fn elementary(packet: &[u8]) -> &[u8] {
	let body = payload(packet);
	if let [_, flags, ..] = packet
		&& flags & 0x40 != 0
		&& let [0, 0, 1, _, _, _, _, _, len, rest @ ..] = body
	{
		return rest.get(usize::from(*len)..).unwrap_or_default();
	}
	body
}

/// A PCR of `ticks` as an adaptation field carries it: the 33-bit base, six reserved bits,
/// all ones as ISO 13818-1 requires, and the 9-bit extension.
pub(crate) fn pcr_field(ticks: u64) -> [u8; 6] {
	let (base, extension) = ((ticks / 300) & ((1 << 33) - 1), ticks % 300);
	[
		(base >> 25) as u8,
		(base >> 17) as u8,
		(base >> 9) as u8,
		(base >> 1) as u8,
		((base as u8) << 7) | 0x7e | (extension >> 8) as u8,
		extension as u8,
	]
}

/// `packets`, the rest of a PES on one PID, rewritten so the first carries the PCR `ticks` in
/// its adaptation field: the payload moves on by the field's bytes, into the stuffing of the
/// last packet or one more packet. `None` unless every packet is the PID's with payload, and
/// its adaptation field, if any, carries nothing but flags and stuffing, as the export
/// writes them.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "payload positions follow complete 188-byte packets, with space reserved for flags and PCR before taking bytes"
)]
fn with_pcr(packets: &[u8], ticks: u64) -> Option<Vec<u8>> {
	let packets = packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
	let first = packets.first()?;
	work(packets.len());
	let mut body = Vec::with_capacity(packets.len() * PAYLOAD);
	let mut flags = Vec::with_capacity(packets.len());
	for (index, packet) in packets.iter().enumerate() {
		if pid(packet) != pid(first) || packet[3] & 0x10 == 0 {
			return None;
		}
		// Only the PES's first packet may start it, and only the flags byte's random access
		// and discontinuity indicators may be set.
		if index != 0 && packet[1] & 0x40 != 0 {
			return None;
		}
		let field = if packet[3] & 0x20 != 0 {
			Some(packet.get(5..5 + usize::from(packet[4]))?)
		} else {
			None
		};
		let flag = field.and_then(|field| field.first().copied()).unwrap_or(0);
		if flag & !0xc0 != 0 {
			return None;
		}
		flags.push(flag);
		body.extend_from_slice(payload(packet));
	}
	if body.is_empty() {
		return None;
	}
	let mut out = Vec::with_capacity((packets.len() + 1) * crate::packet::PACKET_SIZE);
	let mut offset = 0;
	for k in 0.. {
		let start = if k == 0 { first[1] & 0x40 } else { 0 };
		let flag = flags.get(k).copied().unwrap_or(0);
		let mut field = Vec::new();
		if k == 0 {
			field.push(flag | 0x10);
			field.extend_from_slice(&pcr_field(ticks));
		} else if flag != 0 {
			field.push(flag);
		}
		let room = PAYLOAD - if field.is_empty() { 0 } else { 1 + field.len() };
		let take = room.min(body.len() - offset);
		if take < room {
			// Stuffing fills the field out to the packet's end; a field of length 0 is the
			// single byte of stuffing.
			if field.is_empty() && take + 1 < PAYLOAD {
				field.push(0);
			}
			field.resize(PAYLOAD - 1 - take, 0xff);
		}
		out.extend_from_slice(&[first[0], first[1] & !0x40 | start, first[2]]);
		match field.is_empty() && take == PAYLOAD {
			true => out.push(0x10),
			false => {
				out.push(0x30);
				out.push(field.len() as u8);
				out.extend_from_slice(&field);
			}
		}
		out.extend_from_slice(&body[offset..offset + take]);
		offset += take;
		if offset == body.len() {
			break;
		}
	}
	Some(out)
}

/// One grid slot's worth of output.
pub struct Slot<T = ()> {
	/// Slot number on the PCR grid.
	pub index: u128,
	/// The rate used to place this slot's packets, and where they count from.
	pub pace: Option<Pace>,
	/// The first PCR after skipped schedule slots declares a clock jump.
	pub discontinuity: bool,
	/// The PCR that opens the slot, in system clock ticks on the schedule's timeline, which the
	/// wire carries [`Schedule::on_wire`].
	pub pcr: u64,
	/// The media packets, in the order they were muxed.
	pub packets: Vec<u8>,
	/// How many null packets pad the slot to the multiplex rate, its clock packet included.
	pub nulls: usize,
	/// Whether a keyframe's first packet rides in the slot.
	pub keyframe: bool,
	/// The PID of each access unit whose first packet rides in the slot.
	pub units: Vec<Pid>,
	/// Exact positions of the media packets in a padded slot, counting the opening clock.
	positions: Option<Vec<usize>>,
	/// The padded slot opens with a packet of the clock's PID carrying its PCR, so it needs
	/// no clock packet of its own.
	pub clocked: bool,
	/// The PID its clock rides.
	pub clock: Option<Pid>,
	/// The program tables the slot puts in force, as the last of a copy led ([`Schedule::lead`])
	/// goes out in it.
	pub tables: Option<Arc<Psi>>,
	/// The PIDs of the program tables in `packets`.
	system: Vec<Pid>,
	/// Where the first copy of them done in the slot stood, by `seq`.
	tables_seq: Option<u64>,
	/// A completed unit's position in `packets` and the frames it carries.
	completions: Vec<(usize, Vec<T>)>,
}

/// Wire packet count through each completed unit, paired with its caller data.
pub type Completions<T> = VecDeque<(usize, Vec<T>)>;

impl<T> Slot<T> {
	/// The whole slot, opening with its `clock` packet, which carries [`Self::pcr`]
	/// [`Schedule::on_wire`], unless it is [`Self::clocked`]. Padded
	/// slots use the exact positions planned against receiver buffers. Unpadded slots use
	/// smooth weighted round-robin: each PID (the clock packet counted on its own) and the null
	/// packets take positions in proportion to their count, as evenly as they can, every PID
	/// keeping its own order.
	///
	/// A PID's packets in a run would arrive at the multiplex's full rate and overflow its
	/// 512-byte transport buffer, which drains only at its Rx (ISO 13818-1 2.4.2.3): an audio
	/// frame's few packets muxed whole, or a video PID taking most of the slot. The program
	/// tables go just ahead of the first packet muxed after
	/// them, so they still lead the keyframe they were written for and a reader knows each PID
	/// before its first packet. Without a multiplex rate nothing paces them against TBsys and
	/// Bsys: unpadded output makes no system-buffer claim.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::expect_used,
		clippy::indexing_slicing,
		reason = "lane weights equal their queue lengths and positions index those same packets, including after reordering"
	)]
	pub fn layout(
		&mut self,
		clock: &crate::packet::TsPacket,
		null: &crate::packet::TsPacket,
	) -> (Vec<u8>, Completions<T>) {
		let packets = self.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		let finish = |positions: &[usize], completions: Vec<(usize, Vec<T>)>| {
			let mut completions: Vec<_> = completions
				.into_iter()
				.map(|(packet, completions)| (positions[packet] + 1, completions))
				.collect();
			completions.sort_unstable_by_key(|(through, _)| *through);
			Completions::from(completions)
		};
		if let Some(positions) = &self.positions {
			let count = usize::from(!self.clocked) + packets.len() + self.nulls;
			let mut out = Vec::with_capacity(count * crate::packet::PACKET_SIZE);
			if !self.clocked {
				out.extend_from_slice(clock);
			}
			for (&position, packet) in positions.iter().zip(packets) {
				while out.len() / crate::packet::PACKET_SIZE < position {
					out.extend_from_slice(null);
				}
				out.extend_from_slice(packet);
			}
			while out.len() / crate::packet::PACKET_SIZE < count {
				out.extend_from_slice(null);
			}
			return (out, finish(positions, std::mem::take(&mut self.completions)));
		}
		let mut tables = VecDeque::new();
		// Each PID's packets in mux order: the clock's PID first, then the rest as they appear.
		let mut lanes: Vec<(Pid, VecDeque<usize>)> = vec![(pid(clock), VecDeque::new())];
		for (i, packet) in packets.iter().enumerate() {
			let pid = pid(packet);
			if self.system.contains(&pid) {
				tables.push_back(i);
			} else if let Some((_, lane)) = lanes.iter_mut().find(|(p, _)| *p == pid) {
				lane.push_back(i);
			} else {
				lanes.push((pid, VecDeque::from([i])));
			}
		}

		// Every position, each lane (the nulls last) gains its weight and the one furthest
		// ahead takes it, paying back the total: over the slot each takes exactly its weight.
		// The clock takes the first.
		let mut weights: Vec<i64> = lanes
			.iter()
			.map(|(_, lane)| lane.len() as i64)
			.chain([self.nulls as i64])
			.collect();
		weights[0] += 1;
		let total: i64 = weights.iter().sum();
		let mut credit = weights.clone();
		credit[0] -= total;
		// Positions the round-robin has still to lay.
		let mut left = total - 1;

		let mut out = Vec::with_capacity((1 + packets.len() + self.nulls) * crate::packet::PACKET_SIZE);
		let mut positions = if self.completions.is_empty() {
			Vec::new()
		} else {
			vec![0; packets.len()]
		};
		out.extend_from_slice(clock);
		loop {
			let pick = (left > 0).then(|| {
				let mut pick = 0;
				for lane in 1..credit.len() {
					if credit[lane] + weights[lane] > credit[pick] + weights[pick] {
						pick = lane;
					}
				}
				pick
			});
			// The packet the round-robin lays next, `None` for a null.
			let next = pick.map(|pick| lanes.get(pick).map(|(_, lane)| lane[0]));
			// The next table, once the next packet was muxed after it.
			let table = tables
				.front()
				.copied()
				.filter(|&table| next.is_none_or(|next| next.is_some_and(|i| table < i)));
			if let Some(table) = table {
				tables.pop_front();
				if let Some(position) = positions.get_mut(table) {
					*position = out.len() / crate::packet::PACKET_SIZE;
				}
				out.extend_from_slice(&packets[table]);
				continue;
			}
			let Some(pick) = pick else {
				break;
			};
			for (credit, weight) in credit.iter_mut().zip(&weights) {
				*credit += weight;
			}
			credit[pick] -= total;
			left -= 1;
			let packet = match lanes.get_mut(pick) {
				Some((_, lane)) => {
					let i = lane
						.pop_front()
						.expect("a lane takes no more positions than its weight");
					if let Some(position) = positions.get_mut(i) {
						*position = out.len() / crate::packet::PACKET_SIZE;
					}
					&packets[i]
				}
				None => null,
			};
			out.extend_from_slice(packet);
		}
		(out, finish(&positions, std::mem::take(&mut self.completions)))
	}
}

/// What an unpadded slot takes of one unit, before its packets are put in order.
struct Laid<T> {
	kind: Kind,
	seq: u64,
	packets: Bytes,
	completions: Vec<T>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	Si,
	Psi,
	Media,
}

/// Packs muxed access units and the tables that describe them onto the PCR grid.
///
/// Each PID is a lane that keeps its own order, the program tables sharing one, and each slot's
/// packets go earliest deadline first across the lanes, each as soon as its PID's buffers in a
/// receiver admit it. Padded output checks transport occupancy and decoder removal at exact packet
/// positions. A unit may go out as far ahead of its due slot as its PID's decoder buffer reaches,
/// within the `window`, which keeps that far ahead of a heavy passage ([`ahead`]). A slot is laid
/// once no unit still to be pushed could go out in it, so a caller that pushes each unit that far
/// ahead of its due slot has the output trail the decode times by no more than the window.
///
/// The schedule alone repeats tables, on its grid, while media goes out: the program tables last
/// put in force every 100 ms, and each SI table at its period. A caller says only when a version
/// takes over: ahead of the unit that needs it ([`Self::lead`]), or for SI at a time
/// ([`Self::set_si`]).
///
/// With a multiplex rate each slot carries exactly what the rate allows, padded with null
/// packets, and a unit that is not complete by its exact deadline fails the export rather than
/// arrive late. Each slot's PCR marks its reference byte at the rate, so it matches
/// its byte position exactly, and how many packets a slot carries and the PCR it opens with
/// are functions of the slot and its [`Pace`]. Without a rate the stream is unpadded, its PCRs on
/// the grid, and a unit still incomplete in its due slot goes out whole there. A rate that turns
/// up mid-stream takes over from the next slot.
pub struct Schedule<T = ()> {
	/// What is still to go out on each PID, in order. The program tables, whose PAT and PMT go out
	/// together, all ride the PAT's.
	lanes: BTreeMap<Pid, VecDeque<Queued<T>>>,
	/// Slots before its due slot a unit may go out at most: the export's delay.
	window: u128,
	/// How far its timeline runs ahead of the media's ([`origin`]).
	origin: Duration,
	/// The multiplex rate and where its packets count from.
	pace: Option<Pace>,
	/// The rate the tables finished in the slot being laid put in force from the next.
	changed: Option<Option<u64>>,
	/// Full padded slots at the current rate since one last had a spare null position: how
	/// long, with the slot being laid out, the backlog a deadline miss reports has built.
	busy_slots: u128,
	/// What is pushed on each PID as it passes through the receiver's buffers.
	passing: FxHashMap<Pid, Passing>,
	/// The next slot to lay out.
	next: Option<u128>,
	/// A sink explicitly skipped slots since the last output PCR.
	skipped: bool,
	/// The error laying out a slot returned, which left that slot part-way.
	failed: Option<Error>,
	/// The latest due slot pushed: the clock runs at least that far.
	horizon: Option<u128>,
	/// The due slot of the last unit pushed.
	last: Option<u128>,
	/// Each PID's buffers, from [`Self::set_buffer`], but the program tables'.
	buffers: FxHashMap<Pid, Buffer>,
	/// The PID every slot's clock packet rides on, from [`Self::set_clock`] and the tables.
	clock: Option<Pid>,
	/// Units sent into a decoder buffer: their PID, decode nanoseconds and bytes held.
	decoding: VecDeque<(Pid, u128, usize)>,
	/// When each transport buffer's last admitted packet finishes leaving it, and when it
	/// last started filling from empty.
	transport: FxHashMap<Pid, (i128, i128)>,
	/// When Bsys has removed every system byte admitted so far, and the Rsys it empties at
	/// whenever it holds one.
	system: Option<(i128, u128)>,
	/// When each video PID's MB finishes passing its last admitted payload on into EB.
	mb: FxHashMap<Pid, i128>,
	/// Every source has ended, so a unit that misses its deadline is the tail going out late
	/// rather than an output that cannot keep up.
	ended: bool,
	/// The sequence number of the next unit pushed.
	seq: u64,
	psi: PsiState,
	/// The SI tables, by PID and table ID, from [`Self::set_si`].
	si: BTreeMap<SiKey, SiState>,
	/// Whether the grid repeats the program tables, and copies of them share its obligation, off only
	/// for a test comparing against neither.
	#[cfg(test)]
	grid: bool,
	/// Tables to go out ahead of the next unit pushed.
	lead: Option<Tables>,
	/// The timeline opens ([`Self::open`]) and its first tables are still to go out.
	opening: bool,
	/// The first slot a placed unit or SI may go out in: [`OPENING`] slots after the one the first
	/// tables finish in, on a timeline that opens.
	clocked: u128,
	/// The frames the next unit pushed carries ([`Self::complete`]).
	completions: Vec<T>,
}

impl<T> Schedule<T> {
	/// Create an unpadded schedule with the given maximum send-ahead window.
	pub fn new(window: Duration) -> Self {
		Self {
			lanes: BTreeMap::new(),
			window: slot(window),
			origin: origin(window),
			pace: None,
			changed: None,
			busy_slots: 0,
			passing: FxHashMap::default(),
			next: None,
			skipped: false,
			failed: None,
			horizon: None,
			last: None,
			buffers: FxHashMap::default(),
			clock: None,
			decoding: VecDeque::new(),
			transport: FxHashMap::default(),
			system: None,
			mb: FxHashMap::default(),
			ended: false,
			seq: 0,
			psi: PsiState::default(),
			si: BTreeMap::new(),
			#[cfg(test)]
			grid: true,
			lead: None,
			opening: false,
			clocked: 0,
			completions: Vec::new(),
		}
	}

	/// Open the timeline for a reader that has no program clock yet: no placed unit or SI goes out
	/// until a PCR interval has followed the first tables, so the reader can
	/// place every one. A timeline that continues a clock the reader already has needs none.
	pub fn open(&mut self) {
		self.opening = true;
	}

	/// Whether every source has ended, so what is queued still goes out, late if it must.
	/// A source that resumes (a same-identity return) holds its deadlines again.
	pub fn set_ended(&mut self, ended: bool) {
		self.ended = ended;
	}

	/// Whether every source has ended ([`Self::set_ended`]).
	pub fn ended(&self) -> bool {
		self.ended
	}

	/// Pad to `rate` bits per second from the next slot on, or stop padding. A rate that takes
	/// over from another once slots have gone out counts on from its last byte ([`Pace`]).
	pub fn set_rate(&mut self, rate: Option<u64>) -> Result<()> {
		check_rate(rate)?;
		self.apply_rate(rate);
		Ok(())
	}
	fn apply_rate(&mut self, rate: Option<u64>) {
		if self.rate() == rate {
			return;
		}
		self.busy_slots = 0;
		self.pace = rate.map(|rate| match (self.pace, self.next) {
			(Some(pace), Some(next)) => pace.then(rate, next),
			_ => Pace::new(rate, self.origin),
		});
	}

	/// Pad to at least `rate` from the next slot on, and keep every copy of the tables still to
	/// go out from putting a slower rate back in force. Unlike a rate the tables carry
	/// ([`Self::lead`]), a raise only adds room, so it waits for no boundary. Unpadded output and
	/// tables that end the padding stay as they are.
	pub fn raise_rate(&mut self, rate: u64) -> Result<()> {
		check_rate(Some(rate))?;
		if self.rate().is_some_and(|current| current < rate) {
			self.apply_rate(Some(rate));
		}
		let copies = self.lanes.get_mut(&Pid::PAT).into_iter().flatten();
		for carried in copies
			.filter_map(|unit| unit.led_mut())
			.map(|led| &mut led.rate)
			.chain(self.lead.as_mut().map(|tables| &mut tables.rate))
		{
			*carried = carried.map(|carried| carried.max(rate));
		}
		Ok(())
	}

	/// Hold the packets on `pid` to `buffer`, whose transport buffer must hold more than one packet.
	/// The PIDs of tables keep to [`Buffer::SYSTEM`], and an SI table's takes no other.
	pub fn set_buffer(&mut self, pid: Pid, buffer: Buffer) -> Result<()> {
		if self.carries_si(pid) {
			return Err(Error::Shared(pid));
		}
		if buffer.rate == 0 || buffer.leak == Some(0) || buffer.capacity() <= buffer.passes() {
			return Err(Error::Buffer(pid));
		}
		self.buffers.insert(pid, buffer);
		Ok(())
	}

	/// What `pid`'s packets are held to.
	fn buffer(&self, pid: Pid) -> Option<&Buffer> {
		match self.psi.pids.contains(&pid) {
			true => Some(&Buffer::SYSTEM),
			false => self.buffers.get(&pid),
		}
	}

	/// The transport buffer `pid`'s packets enter: TBsys for the program tables, and for the other
	/// reserved system PIDs (CAT, TSDT, IPMP) held to [`Buffer::SYSTEM`], else its own.
	fn transport_buffer(&self, pid: Pid) -> Pid {
		let reserved = || pid.as_u16() <= 3 && self.buffers.get(&pid) == Some(&Buffer::SYSTEM);
		match self.psi.pids.contains(&pid) || reserved() {
			true => Pid::PAT,
			false => pid,
		}
	}

	/// Count every slot's clock packet, which rides on `pid`, against that PID's transport
	/// buffer until tables name another. Unpadded admission retains at least one media packet per
	/// slot.
	pub fn set_clock(&mut self, pid: Pid) {
		self.clock = Some(pid);
	}

	/// Forget the buffers of `pid`, which carries no stream any more, so one that takes it
	/// over goes out under its own.
	pub fn forget(&mut self, pid: Pid) {
		if !self.carries_si(pid) {
			self.buffers.remove(&pid);
		}
	}

	/// Whether an SI table rides `pid`.
	fn carries_si(&self, pid: Pid) -> bool {
		self.si.range((pid, 0)..=(pid, u8::MAX)).next().is_some()
	}

	/// Whether a unit on `pid` is still to go out.
	pub fn holds(&self, pid: Pid) -> bool {
		self.lanes
			.get(&pid)
			.into_iter()
			.flatten()
			.any(|unit| unit.copy.is_none())
	}

	/// The units and tables still to go out, lane by lane.
	fn units(&self) -> impl Iterator<Item = &Queued<T>> {
		self.lanes.values().flatten()
	}

	/// The copies of the program tables still to go out.
	fn copies(&self) -> impl DoubleEndedIterator<Item = &Queued<T>> {
		self.lanes.get(&Pid::PAT).into_iter().flatten()
	}

	/// The lane of `pid`, one it starts being behind every other.
	fn lane(&mut self, pid: Pid) -> &mut VecDeque<Queued<T>> {
		self.lanes.entry(pid).or_default()
	}

	/// Set the SI table `key` (its PID and table ID) to `si` from `at` on the schedule's timeline,
	/// never earlier. A version set later takes over from it, in time and on the wire: no copy of
	/// one follows a copy of the next. It repeats only while media goes out. With nothing queued to run
	/// the grid, versions are taken to come in step with the media: one superseded further before the
	/// newest than the window and the second a gap is backfilled by is dropped, never to go out.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the PCR interval is positive and slots stay on the Duration timeline"
	)]
	pub fn set_si(&mut self, key: SiKey, si: Si, at: Duration) -> Result<()> {
		aligned(&si.packets)?;
		if si.packets.is_empty() || on_other(&si.packets, key.0) {
			return Err(Error::Packets);
		}
		if key.0 == Pid::PAT || self.psi.pids.contains(&key.0) || self.holds(key.0) {
			return Err(Error::Shared(key.0));
		}
		self.buffers.insert(key.0, Buffer::SYSTEM);
		let idle = !self.queued();
		let reach = self.window + BACKFILL;
		let table = self.si.entry(key).or_default();
		table.period = si.period.map(period);
		let latest = table.next.back().map(|(_, packets)| packets).or(table.wire.as_ref());
		if latest.is_none_or(|latest| *latest != si.packets) {
			let from = at.as_nanos().div_ceil(PCR_INTERVAL.as_nanos()) + 1;
			// One that takes over at once leaves the version before it no slot of its own.
			let kept = table.next.partition_point(|&(before, _)| before < from);
			table.next.truncate(kept);
			table.next.push_back((from, si.packets.into()));
			if idle {
				let passed = table.next.partition_point(|&(before, _)| before + reach <= from);
				table.next.drain(..passed.saturating_sub(1));
			}
		}
		Ok(())
	}

	/// Change how often the SI table `key` repeats, if it is set: every slot at most.
	pub fn retime_si(&mut self, key: SiKey, every: Duration) {
		if let Some(table) = self.si.get_mut(&key) {
			table.period = Some(period(every));
		}
	}

	/// Stop sending the SI table `key`.
	pub fn forget_si(&mut self, key: SiKey) {
		self.si.remove(&key);
		self.drop_si(key);
	}

	/// Drop the copy of the SI table `key` queued, unless it is part-way out.
	fn drop_si(&mut self, key: SiKey) {
		if let Some(lane) = self.lanes.get_mut(&key.0) {
			lane.retain(|unit| unit.sent > 0 || !matches!(unit.copy, Some(Copy::Si(other)) if other == key));
		}
	}

	/// Attach caller data to the next unit pushed. [`Slot::layout`] returns all attached items
	/// at its last wire packet, in insertion order. Clearing or refusing the unit drops its data.
	pub fn complete(&mut self, item: T) {
		self.completions.push(item);
	}

	/// Send program tables ahead of the next unit pushed, under its deadline. Copies go out in the
	/// order they were led, so each version follows the one before it, but for one still waiting when
	/// the next is due too, which goes out in its place. A new version is one boundary: no unit of a
	/// stream it adds goes out before it, and its clock PID and multiplex rate take over only once it
	/// has gone out. The grid repeats the version in force, so lead a copy only for a new version or
	/// rate, or where a receiver tunes in. They replace tables no unit has followed yet, as one
	/// refused leaves them, and take over the streams those add.
	pub fn lead(&mut self, mut tables: Tables) {
		if let Some(waiting) = self.lead.take() {
			for pid in waiting.added {
				if !tables.added.contains(&pid) {
					tables.added.push(pid);
				}
			}
		}
		self.lead = Some(tables);
	}

	/// Announce `psi`, a program with no streams left, on the running clock. There is no media
	/// deadline for this copy, so even a low-rate output can take several slots to send it.
	/// Before the first slot there is no clock to carry it, and nothing is queued.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the next slot is at most one past the last on the Duration timeline"
	)]
	pub fn clock_only(&mut self, psi: Arc<Psi>) -> Result<()> {
		self.free(&psi, None)?;
		if let Some(next) = self.next {
			// It follows the tables already queued, so it carries the rate they leave in force.
			let queued = self.copies().rev().find_map(Queued::led).map(|led| led.rate);
			let tables = Tables::new(psi, queued.unwrap_or(self.rate()));
			let by = next * PCR_INTERVAL.as_nanos();
			self.queue_tables(tables, None, Nanos { by, decode: by });
		}
		Ok(())
	}

	/// Check that nothing but tables rides the PIDs of `psi`, `with` a unit on another.
	fn free(&self, psi: &Psi, with: Option<Pid>) -> Result<()> {
		let taken =
			|pid: &&Pid| with == Some(**pid) || (**pid != Pid::PAT && self.holds(**pid)) || self.carries_si(**pid);
		match psi.pids.iter().find(taken) {
			Some(&pid) => Err(Error::Shared(pid)),
			None => Ok(()),
		}
	}

	/// Queue `tables` ahead of the unit on `leads` that `timing` is for, or as soon as they can go.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "no more copies are passed over than the lane holds"
	)]
	fn queue_tables(&mut self, tables: Tables, leads: Option<Pid>, timing: Nanos) {
		let Tables { psi, rate, added } = tables;
		let due = slot_at(timing.by);
		let late = leads.is_none() || self.next.is_some_and(|next| due < next);
		let from = match leads.filter(|_| !late) {
			Some(pid) => due
				.saturating_sub(ahead(self.buffer(pid), self.window))
				.min(self.start(due)),
			None => 0,
		};
		let mut holds = added;
		holds.extend(leads);
		let flagged = psi
			.flagged
			.as_ref()
			.filter(|_| !self.psi.led.as_ref().is_some_and(|led| Arc::ptr_eq(led, &psi)));
		let packets = flagged.unwrap_or(&psi.packets).clone();
		let led = Led {
			psi: psi.clone(),
			flagged: flagged.is_some(),
			rate,
			holds,
			from,
		};
		self.psi.led = Some(psi);
		let mut copy = self.stage(Pid::PAT, timing, packets);
		// Another copy of the same tables may pass one that waits for a later unit.
		let passes = |queued: &Queued<T>, led: &Led| {
			queued.sent == 0
				&& queued.led().is_some_and(|before| {
					(&before.psi, before.rate) == (&led.psi, led.rate)
						&& !before.flagged && before.from > led.from
						&& leads.is_some_and(|pid| !before.holds.contains(&pid))
				})
		};
		let lane = self.lane(Pid::PAT);
		let at = lane.len() - lane.iter().rev().take_while(|queued| passes(queued, &led)).count();
		copy.copy = Some(Copy::Led(led));
		// It goes out in time for those it stands ahead of.
		copy.behind = soonest(lane.range(at..));
		hurry(lane.iter_mut().take(at), from, timing.by.min(copy.behind));
		lane.insert(at, copy);
		self.remap();
	}

	/// Find the program tables' PIDs again.
	fn remap(&mut self) {
		let queued = self.lanes.get(&Pid::PAT).into_iter().flatten().filter_map(Queued::psi);
		let versions = self.psi.wire.iter().chain(queued);
		let mut pids = Vec::new();
		for &pid in versions.flat_map(|psi| &psi.pids) {
			if !pids.contains(&pid) {
				pids.push(pid);
			}
		}
		self.psi.pids = pids;
	}

	/// Queue `unit`, behind any [`Self::lead`] tables.
	///
	/// An error queues nothing: the unit is refused, with the data attached to it
	/// ([`Self::complete`]), and the tables wait for the next. [`Error::Hold`], [`Error::Unit`],
	/// [`Error::Frame`], [`Error::FrameRange`], [`Error::Packets`] and [`Error::Blocked`] are about this
	/// unit and its PID alone, so the export goes on without it: drop a remote sender's rather than
	/// fail everyone else's. A unit placed far ahead still keeps its PID silent until then.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "queued frames and times are bounded at entry and headers are a subset of the total payload"
	)]
	pub fn push(&mut self, unit: Unit) -> Result<()> {
		let completions = std::mem::take(&mut self.completions);
		let Unit {
			pid,
			due,
			packets,
			prefix,
			keyframe,
			frames,
		} = unit;
		let (timing, place) = match due {
			Due::By(_) if prefix > 0 => return Err(Error::FrameRange(pid)),
			Due::By(Timing { by, decode }) => (
				Nanos {
					by: by.as_nanos(),
					decode: decode.as_nanos(),
				},
				None,
			),
			Due::At { at, decode } => (
				Nanos {
					by: decode.max(at).as_nanos(),
					decode: decode.as_nanos(),
				},
				Some((at.as_nanos(), prefix)),
			),
		};
		aligned(&packets)?;
		if on_other(&packets, pid) {
			return Err(Error::Packets);
		}
		if pid == Pid::PAT || self.psi.pids.contains(&pid) || self.carries_si(pid) {
			return Err(Error::Shared(pid));
		}
		if let Some(tables) = &self.lead {
			check_rate(tables.rate)?;
			self.free(&tables.psi, Some(pid))?;
		}
		let mut frames: Vec<_> = frames
			.into_iter()
			.map(|frame| (frame.decode.as_nanos(), frame.bytes))
			.collect();
		let listed = frames.iter().fold(0, |sum: usize, &(_, len)| sum.saturating_add(len));
		if listed > packets.len()
			|| frames.first().is_some_and(|&(decode, _)| decode != timing.decode)
			|| !frames.is_sorted_by_key(|&(decode, _)| decode)
			|| place.is_some_and(|(_, prefix)| prefix > PAYLOAD)
		{
			return Err(Error::FrameRange(pid));
		}
		if frames.len() < 2 {
			frames.clear();
		}
		// An ended source relaxes deadlines, never buffer sizes: such a unit never fits.
		let size = self.buffers.get(&pid).and_then(|buffer| buffer.size);
		let whole = packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		let bytes: usize = whole.iter().map(|packet| payload(packet).len()).sum();
		let body: usize = whole.iter().map(|packet| elementary(packet).len()).sum();
		if let Some(size) = size {
			// The PES header leaves the decoder buffer with the first frame after it.
			if let Some(first) = frames.first_mut() {
				first.1 += bytes - body;
			}
			// A placed PES's frames leave the buffer one by one as it streams in, so only each
			// has to fit; any other unit arrives whole by its first frame's decode time.
			if let Some(largest) = frames.iter().map(|&(_, bytes)| bytes).max().filter(|_| place.is_some()) {
				if largest > size {
					return Err(Error::Frame { pid, largest, size });
				}
			} else if bytes > size {
				// Only the error names the elementary size, so the PES headers are parsed here.
				let headers: usize = whole
					.iter()
					.filter(|packet| packet[1] & 0x40 != 0)
					.map(|packet| payload(packet))
					.filter(|body| body.starts_with(&[0, 0, 1]) && body.len() >= 9)
					.map(|body| 9 + usize::from(body[8]))
					.sum();
				let elementary = bytes.saturating_sub(headers);
				return Err(Error::Unit {
					pid,
					elementary,
					bytes,
					size,
				});
			}
		}
		let hold = duration(longest(
			place.map_or(timing.by, |(place, _)| place),
			timing.decode,
			&frames,
			size,
		));
		let limit = self.hold(pid);
		if hold > limit {
			return Err(Error::Hold { pid, hold, limit });
		}
		let late = self.next.is_some_and(|next| slot_at(timing.by) < next);
		// A receiver holds most data for no longer than a second, so by then it is late for any decode
		// time it could have had.
		let wait = (self.window * PCR_INTERVAL.as_nanos()).max(HOLD.as_nanos());
		let now = self.now();
		let from = place.map_or(now, |(place, _)| place.max(now));
		// Late media on a PID without a buffer passes at the multiplex rate, which bounds it instead.
		let rate = self.rate().filter(|_| late && place.is_none());
		let (released, opens) = self.opens(pid, timing.by, rate);
		let blocked = if place.is_some() || late {
			opens > from + wait
		} else {
			// Only at a multiplex rate does it fail the export to miss its deadline.
			released > timing.by + if self.pace.is_some() { 0 } else { wait }
		};
		if blocked && !packets.is_empty() {
			return Err(Error::Blocked(pid));
		}
		// The entire unit is valid, so commit the leading tables.
		if let Some(tables) = self.lead.take() {
			// They go out ahead of the first byte of a placed unit, which a decode time well past
			// its placement would otherwise let them hold the lane until, past later tables' due.
			let timing = Nanos {
				by: place.map_or(timing.by, |(place, _)| place.min(timing.by)),
				..timing
			};
			self.queue_tables(tables, Some(pid), timing);
		}
		if packets.is_empty() {
			return Ok(());
		}
		// Continue the grid until the last decoder removal, even when transport
		// has to finish earlier to allow the receiver to drain its buffer.
		let last = timing
			.by
			.max(frames.last().map_or(timing.decode, |&(decode, _)| decode));
		self.horizon = self.horizon.max(Some(last.div_ceil(PCR_INTERVAL.as_nanos())));
		let mut unit = self.stage(pid, timing, packets.into());
		self.last = Some(unit.due);
		unit.keyframe = keyframe;
		unit.place = place;
		unit.frames = frames;
		unit.completions = completions;
		// Late media catches up as it can: it has missed its deadline already.
		if place.is_some() {
			// What its own PID takes is not for the multiplex to make up.
			unit.begin = from.max(opens) + wait;
		}
		// The tables it waits for go out in time for it, and those ahead of them.
		let (from, by) = (self.release(&unit), place.map_or(timing.by, |(place, _)| place));
		let copies = self.lane(Pid::PAT);
		let waits = copies
			.iter()
			.rposition(|copy| copy.led().is_some_and(|led| led.holds.contains(&pid)));
		hurry(copies.iter_mut().take(waits.map_or(0, |at| at + 1)), from, by);
		let buffer = self.buffer(pid).copied();
		let passing = self.passing.entry(pid).or_default();
		passing.released = passing.released.max(from.saturating_sub(1) * PCR_INTERVAL.as_nanos());
		passing.by = timing.by;
		if buffer.is_some_and(|buffer| buffer.size.is_some()) {
			for (decode, bytes) in unit.frames().map(|(decode, frame)| (decode, frame.min(bytes))) {
				passing.held += bytes;
				passing.decoding.push(Reverse((decode, bytes)));
			}
		}
		let (count, body) = (unit.count() as u64, body as u64);
		let begins = opens.max(passing.released).max(passing.room(buffer, now, 0));
		passing.opens = begins + passes(buffer, rate, count, body);
		passing.packets += count;
		passing.elementary += body;
		unit.through = (passing.packets, passing.elementary);
		let lane = self.lane(pid);
		hurry(lane.iter_mut(), from, timing.by.min(unit.begin));
		lane.push_back(unit);
		self.lanes.retain(|_, lane| !lane.is_empty());
		Ok(())
	}

	/// When the next slot opens.
	#[expect(clippy::arithmetic_side_effects, reason = "slot indices fit the Duration timeline")]
	fn now(&self) -> u128 {
		self.next.unwrap_or_default().saturating_sub(1) * PCR_INTERVAL.as_nanos()
	}

	/// When the units pushed on `pid` have all been released, and the soonest one due `by` then could
	/// begin behind them with the multiplex to itself: once each has passed through the receiver's
	/// transport buffer, and MB for video, or at `rate` without one, and its decoder buffer has room.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "queued sizes and times are bounded at entry"
	)]
	fn opens(&mut self, pid: Pid, by: u128, rate: Option<u64>) -> (u128, u128) {
		let now = self.now();
		let mut opens = now;
		let buffer = self.buffer(pid).copied();
		let Some(passing) = self.passing.get_mut(&pid) else {
			return (now, opens);
		};
		let mut lane = self.lanes.get(&pid).into_iter().flatten();
		if let Some(front) = lane.find(|unit| unit.copy.is_none()) {
			let left = front.remaining() as u64;
			let (packets, elementary) = (passing.packets - front.through.0, passing.elementary - front.through.1);
			opens += passes(buffer, rate, packets + left, elementary + left * PAYLOAD as u64);
		}
		opens = opens.max(passing.opens).max(passing.room(buffer, now, PAYLOAD));
		let released = passing.released.max(now);
		// Without a rate, what is due goes out whatever the buffers hold, with those ahead of it.
		if self.pace.is_none() {
			opens = opens.min(released.max(by.min(passing.by)));
		}
		(released, opens)
	}

	/// The longest a receiver may hold data on `pid`, by the tables its next unit goes out under.
	fn hold(&self, pid: Pid) -> Duration {
		let psi = self.lead.as_ref().map(|tables| &tables.psi).or(self.psi.led.as_ref());
		psi.map_or(HOLD, |psi| psi.hold(pid))
	}

	/// `packets` to go out on the lane of `pid` by `timing`, after everything queued before.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "a 64-bit count of units outlasts any output"
	)]
	fn stage(&mut self, pid: Pid, timing: Nanos, packets: Bytes) -> Queued<T> {
		let due = slot_at(timing.by);
		let seq = self.seq;
		self.seq += 1;
		Queued {
			seq,
			pid,
			due,
			timing,
			behind: u128::MAX,
			start: self.start(due),
			packets,
			sent: 0,
			keyframe: false,
			late: self.next.is_some_and(|next| due < next),
			place: None,
			begin: u128::MAX,
			through: (0, 0),
			held: 0,
			frames: Vec::new(),
			copy: None,
			completions: Vec::new(),
		}
	}

	/// The PIDs the program tables still to go out hold back, each with the first of them that
	/// does: a unit on one, pushed after those tables, waits for them.
	fn holding(&self) -> FxHashMap<Pid, u64> {
		let mut held = FxHashMap::default();
		for copy in self.copies().filter(|copy| copy.remaining() > 0) {
			for &pid in copy.led().into_iter().flat_map(|led| &led.holds) {
				let first = held.entry(pid).or_insert(copy.seq);
				*first = copy.seq.min(*first);
			}
		}
		held
	}

	/// Whether a unit, or tables a caller led, are still to go out.
	pub fn queued(&self) -> bool {
		!self.units().all(Queued::idle)
	}

	/// Whether nothing is left to lay out: every unit sent, the clock past its decode time, and every
	/// SI version that took over by then sent, though an opening held it back.
	pub fn is_empty(&self) -> bool {
		self.units().all(Queued::idle)
			&& self.horizon.is_none_or(|horizon| {
				let held = self.si_from().filter(|&from| from <= horizon.max(self.clocked));
				held.is_none() && self.next.is_some_and(|next| next > horizon)
			})
	}

	/// The first slot an SI version none has gone out of may go out in.
	fn si_from(&self) -> Option<u128> {
		let version = |table: &SiState| match table.began {
			None if table.wire.is_some() => Some(0),
			_ => table.next.front().map(|&(from, _)| from),
		};
		let from = self.si.values().filter_map(version).min();
		from.filter(|_| !self.opening).map(|from| from.max(self.clocked))
	}

	/// PIDs whose next packet continues a PES or section already on the wire.
	pub fn interrupted(&self) -> impl Iterator<Item = Pid> {
		self.units().filter(|unit| unit.sent > 0).filter_map(|unit| {
			let packet = unit
				.packets
				.as_chunks::<{ crate::packet::PACKET_SIZE }>()
				.0
				.get(unit.sent)?;
			(packet[1] & 0x40 == 0).then(|| pid(packet))
		})
	}

	/// Drop everything queued and start the grid afresh, past any error [`Self::advance`] returned.
	/// The program tables have to be led again, and the last version of each SI table set stands.
	pub fn clear(&mut self) {
		self.failed = None;
		self.lanes.clear();
		self.completions.clear();
		self.decoding.clear();
		self.passing.clear();
		self.transport.clear();
		self.system = None;
		self.mb.clear();
		self.next = None;
		self.skipped = false;
		// A new timeline counts its rate from slot zero, as one set before any slot went out.
		self.pace = self.pace.map(|pace| Pace::new(pace.rate, self.origin));
		self.changed = None;
		self.busy_slots = 0;
		self.horizon = None;
		self.last = None;
		self.ended = false;
		self.lead = None;
		self.psi = PsiState {
			led: self.psi.wire.take(),
			..PsiState::default()
		};
		self.remap();
		for table in self.si.values_mut() {
			if let Some((_, latest)) = table.next.pop_back() {
				(table.wire, table.began) = (Some(latest), None);
				table.next.clear();
			}
			table.began = table.began.filter(|_| table.period.is_none());
		}
		// An opening still pending stays: its tables never went out, so the reader has no clock
		// for the next timeline to continue.
		self.clocked = 0;
	}

	/// The first slot `unit` may go out in: [`ahead`] of its due slot, and never before the
	/// slot after the unit pushed ahead of it needs. A packed PES is due by its first frame.
	///
	/// A placed PES goes no earlier than the slot whose bytes reach its placement: at a
	/// multiplex rate the one whose span holds it, where [`Self::padded`] times each packet,
	/// and otherwise the first that opens at or after it, as nothing times the packets
	/// within an unpadded slot. Slot `index` opens one slot behind its boundary ([`grid_pcr`]).
	/// On a timeline that [opens](Self::open), it waits for the opening's PCR interval too.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "media times are bounded by Duration and computed in u128 nanoseconds"
	)]
	fn release(&self, unit: &Queued<T>) -> u128 {
		if let Some((place, _)) = unit.place {
			let slot = PCR_INTERVAL.as_nanos();
			let release = match self.pace {
				Some(_) => place / slot + 1,
				None => place.div_ceil(slot) + 1,
			};
			return release.max(self.clocked);
		}
		if unit.sent > 0 {
			return 0;
		}
		if let Some(led) = unit.led() {
			return led.from;
		}
		if unit.late || unit.copy.is_some() {
			return 0;
		}
		let ahead = ahead(self.buffer(unit.pid), self.window);
		unit.due.saturating_sub(ahead).min(unit.start)
	}

	/// The slot [`Self::next`] lays out next, with `known` as it would be given.
	fn index(&self, known: Option<u128>) -> Option<u128> {
		let first = self
			.lanes
			.values()
			.filter_map(|lane| lane.iter().find(|unit| !unit.idle()))
			.map(|unit| self.release(unit))
			.min();
		match (self.next, first) {
			(None, None) => None,
			(None, Some(first)) => Some(first),
			// Skip the empty slots of a long gap, keeping the second before what comes next.
			(Some(next), first) => {
				// An opening's PCR interval runs slot by slot to the SI it holds, which goes out on a
				// clock the reader has measured.
				let target = first
					.or(known)
					.map(|target| self.si_from().map_or(target, |si| target.min(si)));
				Some(next.max(target.map_or(0, |target| target.saturating_sub(BACKFILL))))
			}
		}
	}

	/// The next slot to lay out, and the first slot a unit still to be pushed could go out in
	/// once every unit that may ride it is known: the `known` that settles it. A running
	/// clock can settle the very next slot before one with queued media comes due.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the next boundary is one interval past a slot in the Duration timeline"
	)]
	pub fn upcoming(&self, continuous: bool) -> Option<(u128, u128)> {
		let index = self.next.filter(|_| continuous).or_else(|| self.index(None))?;
		Some((index, index + 1))
	}

	/// The earliest slot for tables leading the next unit, including the backfill
	/// from the previous deadline that [`Self::advance`] allows.
	pub fn tables_slot(&self, by: Duration, buffer: Option<&Buffer>) -> u128 {
		let due = slot(by);
		let release = due.saturating_sub(ahead(buffer, self.window)).min(self.start(due));
		release.max(self.next.unwrap_or_default())
	}

	/// The first slot of the backfill before a unit due in slot `due`.
	fn start(&self, due: u128) -> u128 {
		// A long silence cannot let resumed media precede its own send-ahead.
		self.last
			.filter(|last| due.saturating_sub(*last) <= BACKFILL)
			.map_or(due, |last| last.saturating_add(1).min(due))
	}

	/// Current padding bitrate in bits per second, absent for variable-rate output.
	pub fn rate(&self) -> Option<u64> {
		self.pace.map(|pace| pace.rate)
	}

	/// The rate the next slot is laid at, and where its packets count from.
	pub fn pace(&self) -> Option<Pace> {
		self.pace
	}

	/// How far its timeline runs ahead of the media's: add it to every media time given here, so
	/// a unit decoding up to [`LEAD`] before the media's zero still has an unsigned time to go
	/// out ahead of.
	pub fn origin(&self) -> Duration {
		self.origin
	}

	/// The PCR on the wire for `ticks` on its timeline ([`Slot::pcr`]): [`Self::origin`] back on
	/// the media's, through the 33-bit wrap below its zero as a DTS there goes.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "both terms are reduced to one PCR period, and whole u64 seconds in ticks fit u128"
	)]
	pub fn on_wire(&self, ticks: u64) -> u64 {
		let origin = u128::from(self.origin.as_secs()) * SYSTEM_CLOCK % PCR_WRAP;
		((u128::from(ticks) % PCR_WRAP + PCR_WRAP - origin) % PCR_WRAP) as u64
	}

	/// Skip slots in an empty grid after its sink fell behind.
	pub fn skip_empty(&mut self, index: u128) -> Result<()> {
		if !self.is_empty() || index > slot(Duration::MAX) || self.next.is_some_and(|next| index < next) {
			return Err(Error::Skip);
		}
		self.skipped |= self.next.is_some_and(|next| next < index);
		self.next = Some(index);
		Ok(())
	}

	#[cfg(test)]
	pub fn next(&mut self, known: Option<u128>) -> Result<Option<Slot<T>>> {
		self.advance(known, false)
	}

	/// Lay out the next slot, if it is settled.
	///
	/// `known` is the first slot a unit still to be pushed could go out in,
	/// which settles every slot before it; `None` means nothing more is coming, so every
	/// queued unit goes out and the clock runs on to the last decode time.
	///
	/// An error ends the timeline: every later call returns it again until [`Self::clear`].
	pub fn advance(&mut self, known: Option<u128>, continuous: bool) -> Result<Option<Slot<T>>> {
		if let Some(err) = &self.failed {
			return Err(err.clone());
		}
		let slot = self.lay(known, continuous);
		self.failed = slot.as_ref().err().cloned();
		slot
	}

	/// Lay out the next slot for [`Self::advance`], whose error leaves it part-way.
	#[expect(clippy::arithmetic_side_effects, reason = "slot indices fit the Duration timeline")]
	fn lay(&mut self, known: Option<u128>, continuous: bool) -> Result<Option<Slot<T>>> {
		if known.is_none() && self.is_empty() {
			return Ok(None);
		}
		let Some(index) = self.next.filter(|_| continuous).or_else(|| self.index(known)) else {
			return Ok(None);
		};
		if index > slot(Duration::MAX) {
			return Err(Error::Skip);
		}
		if known.is_some_and(|known| index >= known) {
			return Ok(None);
		}
		work(self.lanes.len());
		// The first tables finish in the first slot unless their buffers hold them back, and a
		// placed unit beside them there would go out ahead of its clock.
		if self.opening && self.next.is_none() {
			self.clocked = index + OPENING;
		}
		self.supersede(index);
		self.repeat(index);
		self.repeat_si(index);
		let mut out = Slot {
			index,
			pace: self.pace,
			// A long outage jumps to the start of its backfill. Flag that first PCR, not a
			// still-queued slot on the old clock, nor the media slot after the backfill.
			discontinuity: std::mem::take(&mut self.skipped) || self.next.is_some_and(|next| index > next),
			pcr: self.pace.map_or_else(|| grid_pcr(index), |pace| pace.pcr(index)) as u64,
			packets: Vec::new(),
			nulls: 0,
			keyframe: false,
			units: Vec::new(),
			positions: None,
			clocked: false,
			clock: self.clock,
			tables: None,
			system: Vec::new(),
			tables_seq: None,
			completions: Vec::new(),
		};
		self.next = Some(index + 1);
		match self.pace {
			Some(pace) => self.padded(pace, &mut out)?,
			None => self.unpadded(&mut out),
		}
		// Each unit that has gone out whole is in its decoder buffer.
		for lane in self.lanes.values_mut() {
			let sent = lane.iter().take_while(|unit| unit.remaining() == 0).count();
			for unit in lane.drain(..sent) {
				self.decoding.extend(unit.leaving());
			}
		}
		self.lanes.retain(|_, lane| !lane.is_empty());
		if out.tables.is_some() {
			self.remap();
		}
		if let Some(rate) = self.changed.take() {
			self.apply_rate(rate);
		}
		Ok(Some(out))
	}

	/// Fold each version of the program tables not begun by slot `index` into the next, where that is
	/// due too: they come faster than Bsys passes them on, and only the last tells a reader anything.
	/// What waited for either waits for that one. One that flags a break goes out unless the next
	/// flags one too, so at most two ever wait past their slot.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the position runs from one to the lane's length"
	)]
	fn supersede(&mut self, index: u128) {
		let Some(lane) = self.lanes.get_mut(&Pid::PAT) else {
			return;
		};
		let due = |unit: &Queued<T>| unit.sent == 0 && unit.needed() <= index;
		let mut at = 1;
		while let Some([before, unit]) = lane.make_contiguous().get_mut(at - 1..=at) {
			let folds = due(before) && due(unit);
			if let (Some(old), Some(new)) = (before.led_mut(), unit.led_mut())
				&& folds && (!old.flagged || new.flagged)
			{
				for pid in old.holds.drain(..) {
					if !new.holds.contains(&pid) {
						new.holds.push(pid);
					}
				}
				new.from = new.from.min(old.from);
				unit.behind = unit.behind.min(before.timing.by).min(before.behind);
				unit.seq = unit.seq.min(before.seq);
				lane.remove(at - 1);
				at = at.saturating_sub(1).max(1);
			} else {
				at += 1;
			}
		}
	}

	/// Queue a copy of the tables in force as slot `index` opens a [`TABLE_REPEAT`] period, unless
	/// one went out within it.
	///
	/// Periods are absolute on the grid, so two exporters of a broadcast that saw the same rate
	/// history repeat in the same slots. The copy is due in its slot and goes out as soon as TBsys
	/// and Bsys take it, ahead of any led but not yet begun; one still in Bsys covers it
	/// ([`Self::covered`]). It gives way to a copy that changes the tables or the rate and is due
	/// soon enough, or free to go out already, as repeating what that replaces would only hold it up.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "table repetition uses nonzero fixed slot periods on the Duration timeline"
	)]
	fn repeat(&mut self, index: u128) {
		let period = index / REPEAT_SLOTS;
		let Some(wire) = &self.psi.wire else {
			return;
		};
		#[cfg(test)]
		if !self.grid {
			return;
		}
		if self.psi.period.is_some_and(|last| period <= last)
			// One begun finishes first, and one repeat waits at a time: tables too large for Bsys to
			// take each period repeat as fast as it takes them.
			|| self.copies().next().is_some_and(|copy| copy.sent > 0 || copy.idle())
			|| !self.flowing()
		{
			return;
		}
		let rate = self.rate();
		let began = self.psi.began.unwrap_or_default();
		if let Some((copy, led)) = self
			.copies()
			.filter_map(|copy| Some((copy, copy.led()?)))
			.find(|(_, led)| led.psi != *wire || led.rate != rate)
			&& (copy.needed() <= (began + REPEAT_WAIT).max(index + REPEAT_SLOTS)
				|| (led.from <= index && index < began + REPEAT_FREE))
		{
			return;
		}
		let wire = wire.clone();
		let by = (index + 1) * PCR_INTERVAL.as_nanos();
		let mut copy = self.stage(Pid::PAT, Nanos { by, decode: by }, wire.packets.clone());
		copy.copy = Some(Copy::Grid(wire));
		// It goes out in time for those it stands ahead of.
		copy.behind = soonest(self.copies());
		self.lane(Pid::PAT).push_front(copy);
	}

	/// Whether media is still to go out: tables repeat only around it, as a clock running on without
	/// it, through a stall or as a tail ahead of a switch, carries only the clock.
	fn flowing(&self) -> bool {
		self.lanes
			.values()
			.filter_map(VecDeque::front)
			.any(|unit| unit.copy.is_none())
	}

	/// Put each SI version due by slot `index` in force, and queue a copy of each table that has
	/// none in its period, or whose version none has gone out of. Periods are absolute on the grid, as
	/// [`Self::repeat`]'s are. A copy is due in its slot, and a version that takes over drops the copy
	/// of the one before it unless that is part-way out, which it then follows.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "SI periods are at least a slot and due times use u128 nanoseconds"
	)]
	fn repeat_si(&mut self, index: u128) {
		let open = !self.opening && index >= self.clocked;
		let flowing = self.flowing();
		let mut due = Vec::new();
		for (key, table) in &mut self.si {
			let mut revised = false;
			let passed = table.next.partition_point(|&(from, _)| from <= index);
			if let Some((_, packets)) = table.next.drain(..passed).next_back() {
				(table.wire, table.began, revised) = (Some(packets), None, true);
			}
			let missing = match (table.began, table.period) {
				(None, _) => true,
				(Some(began), Some(period)) => index / period > began / period,
				(Some(_), None) => false,
			};
			// Only repeats wait for media: each version goes out as it takes over.
			let open = open && (flowing || table.began.is_none());
			if let Some(packets) = table.wire.as_ref().filter(|_| revised || (open && missing)) {
				due.push((*key, packets.clone(), revised, open));
			}
		}
		let by = (index + 1) * PCR_INTERVAL.as_nanos();
		for (key, packets, revised, open) in due {
			if revised {
				self.drop_si(key);
			}
			let queued =
				|unit: &Queued<T>| matches!(unit.copy, Some(Copy::Si(other)) if other == key && unit.sent == 0);
			if !open || self.lanes.get(&key.0).into_iter().flatten().any(queued) {
				continue;
			}
			let mut copy = self.stage(key.0, Nanos { by, decode: by }, packets);
			copy.copy = Some(Copy::Si(key));
			self.lane(key.0).push_back(copy);
		}
	}

	/// Every lane as the slot opens, in the order equal deadlines go out: SI, then as pushed.
	fn heads(&self) -> Vec<Head> {
		let mut heads: Vec<_> = self
			.lanes
			.iter()
			.filter_map(|(&pid, lane)| {
				let unit = lane.front()?;
				let head = Head {
					pid,
					at: 0,
					buffer: self.buffer(pid).copied(),
					transport: self.transport_buffer(pid),
				};
				Some(((!matches!(unit.copy, Some(Copy::Si(_))), unit.seq), head))
			})
			.collect();
		heads.sort_by_key(|(order, _)| *order);
		heads.into_iter().map(|(_, head)| head).collect()
	}

	/// The next of `head`'s lane to go out.
	fn head(&self, head: &Head) -> Option<&Queued<T>> {
		self.lanes.get(&head.pid)?.get(head.at)
	}

	/// The bytes in each PID's decoder buffer of the frames that decode from `from` on.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the bytes held are at most those of the packets sent"
	)]
	fn occupancy(&mut self, from: i128) -> FxHashMap<Pid, usize> {
		self.decoding.retain(|&(_, decode, _)| decode as i128 >= from);
		let mut occupancy = FxHashMap::default();
		for &(pid, _, held) in &self.decoding {
			*occupancy.entry(pid).or_default() += held;
		}
		for unit in self.lanes.values().filter_map(VecDeque::front) {
			if unit.held > 0 && unit.last_decode() as i128 >= from {
				*occupancy.entry(unit.pid).or_default() += unit.held;
			}
		}
		occupancy
	}

	/// Whether the receiver still holds these tables at `now`, with the same clock and rate: another
	/// copy adds nothing, so it is done where it stands.
	fn covered(&self, unit: &Queued<T>, now: i128) -> bool {
		#[cfg(test)]
		if !self.grid {
			return false;
		}
		let changes = |led: &Led| {
			led.flagged || Some(led.psi.clock) != self.clock || led.rate != self.changed.unwrap_or(self.rate())
		};
		unit.sent == 0
			&& !self.opening
			&& !unit.led().is_some_and(changes)
			&& unit.psi().is_some_and(|psi| {
				self.psi
					.held
					.as_ref()
					.is_some_and(|(held, until)| held == psi && now < *until)
			})
	}

	/// Note in `out` what begins there with `head`'s unit.
	fn begin(&mut self, head: &Head, out: &mut Slot<T>) {
		let Some(unit) = self.lanes.get(&head.pid).and_then(|lane| lane.get(head.at)) else {
			return;
		};
		if unit.sent > 0 {
			return;
		}
		out.keyframe |= unit.keyframe;
		match &unit.copy {
			None => (out.units).extend(std::iter::repeat_n(unit.pid, unit.frames.len().max(1))),
			Some(Copy::Si(key)) => {
				if let Some(table) = self.si.get_mut(key) {
					table.began = Some(out.index);
				}
			}
			Some(Copy::Led(_) | Copy::Grid(_)) => self.psi.began = Some(out.index),
		}
	}

	/// Move `head` past its unit, all sent, or tables the receiver already holds. Led tables put
	/// themselves in force from the next slot on, and the receiver holds a copy sent whole `until`
	/// then. Returns whether units may have waited for them.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "a head moves no further than its lane's length and slot indices fit the timeline"
	)]
	fn finish(&mut self, head: &mut Head, until: Option<i128>, out: &mut Slot<T>) -> bool {
		let Some(unit) = self.lanes.get_mut(&head.pid).and_then(|lane| lane.get_mut(head.at)) else {
			return false;
		};
		head.at += 1;
		let Some(psi) = unit.psi().cloned() else {
			return false;
		};
		let led = unit.led().map(|led| (led.rate, led.flagged));
		// Done where it stands, if covered.
		unit.sent = unit.count();
		out.tables_seq = Some(out.tables_seq.map_or(unit.seq, |seq| seq.min(unit.seq)));
		self.psi.period = self.psi.period.max(Some(out.index / REPEAT_SLOTS));
		if let Some(until) = until.filter(|_| !led.is_some_and(|(_, flagged)| flagged)) {
			self.psi.held = Some((psi.clone(), until));
		}
		let Some((rate, _)) = led else {
			return false;
		};
		self.clock = Some(psi.clock);
		self.changed = Some(rate);
		if std::mem::take(&mut self.opening) {
			self.clocked = self.clocked.max(out.index + OPENING);
		}
		self.psi.wire = Some(psi.clone());
		out.tables = Some(psi);
		true
	}

	/// Take the next `count` packets of `head`'s unit into an unpadded slot, which counts each one's
	/// payload as whole.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "admission takes no more packets than the unit has left"
	)]
	fn take(&mut self, head: &Head, count: usize, out: &mut Slot<T>) -> Option<Laid<T>> {
		self.begin(head, out);
		let unit = self.lanes.get_mut(&head.pid)?.get_mut(head.at)?;
		if unit.decoder(head.buffer).is_some() {
			unit.held += count * PAYLOAD;
		}
		if let Some(psi) = unit.psi() {
			out.system.extend(&psi.pids);
		}
		let from = unit.sent * crate::packet::PACKET_SIZE;
		unit.sent += count;
		Some(Laid {
			kind: match &unit.copy {
				Some(Copy::Si(_)) => Kind::Si,
				Some(Copy::Led(_) | Copy::Grid(_)) => Kind::Psi,
				None => Kind::Media,
			},
			seq: unit.seq,
			packets: unit.packets.slice(from..unit.sent * crate::packet::PACKET_SIZE),
			completions: unit.completed(),
		})
	}

	/// Lay out a slot without a multiplex rate.
	///
	/// Earliest deadline first across lanes. A lane whose unit stops short (its buffers full,
	/// or not yet released) takes nothing more this slot, so each keeps its own order. What is due by
	/// then goes out whole whatever the buffers hold, with all it follows or waits for.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "admission consumes whole packets from the current unit and lanes index the slot's own heads"
	)]
	fn unpadded(&mut self, out: &mut Slot<T>) {
		let (index, clock) = (out.index, out.clock);
		// Unpadded layout has no exact packet clock until the slot is assembled, so it
		// retains units until their decode instant is behind the opening grid point, and the slot
		// lays copies of tables back to back: another of the same adds only a burst.
		let opens = (index.saturating_sub(1) * PCR_INTERVAL.as_nanos()) as i128;
		let until = Some(opens + PCR_INTERVAL.as_nanos() as i128);
		let mut occupancy = self.occupancy(opens);
		let mut carried: FxHashMap<Pid, usize> = FxHashMap::default();
		let mut holding = self.holding();
		let mut heads = self.heads();
		let mut laid = Vec::new();
		let turn = |unit: &Queued<T>, lane| {
			let si = matches!(unit.copy, Some(Copy::Si(_)));
			Reverse(((!si, unit.needed(), unit.seq), lane))
		};
		let mut ready: BinaryHeap<_> = heads
			.iter()
			.enumerate()
			.filter_map(|(lane, head)| Some(turn(self.head(head)?, lane)))
			.collect();
		let mut passed = Vec::new();
		while let Some(Reverse((_, lane))) = ready.pop() {
			work(1);
			let Some(unit) = self.head(&heads[lane]) else {
				continue;
			};
			if self.release(unit) > index {
				continue;
			}
			if holding.get(&unit.pid).is_some_and(|&seq| seq < unit.seq) {
				passed.push(turn(unit, lane));
				continue;
			}
			let mut held = None;
			if !self.covered(unit, opens) {
				let buffer = heads[lane].buffer;
				let size = unit.decoder(buffer);
				let mut n = 0;
				for packet in &unit.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0[unit.sent..] {
					let pid = self::pid(packet);
					let cap = buffer.map_or(usize::MAX, |buffer| buffer.per_slot(index, clock == Some(pid)));
					let count = carried.entry(pid).or_default();
					if *count >= cap {
						break;
					}
					if let Some(size) = size {
						let held = occupancy.entry(pid).or_default();
						if *held + PAYLOAD > size {
							break;
						}
						*held += PAYLOAD;
					}
					*count += 1;
					n += 1;
				}
				let whole = n == unit.remaining();
				if n > 0 {
					laid.extend(self.take(&heads[lane], n, out));
				}
				if !whole {
					continue;
				}
				held = until;
			}
			if self.finish(&mut heads[lane], held, out) {
				holding = self.holding();
				// What they held back may go now.
				ready.extend(passed.drain(..));
			}
			if let Some(unit) = self.head(&heads[lane]) {
				ready.push(turn(unit, lane));
			}
		}

		// A unit due takes those ahead of it on its lane along, or waits for one not yet released,
		// and the tables any of them waits for.
		let mut waiting: FxHashMap<Pid, u64> = FxHashMap::default();
		let mut through = vec![0; heads.len()];
		for (head, through) in heads.iter().zip(&mut through).filter(|(head, _)| head.pid != Pid::PAT) {
			let units = self.lanes.get(&head.pid).into_iter().flatten().enumerate();
			let due = units
				.skip(head.at)
				.take_while(|(_, unit)| unit.copy.is_none() && unit.needed() <= index && self.release(unit) <= index)
				.filter(|(_, unit)| unit.due <= index)
				.last();
			if let Some((at, unit)) = due {
				*through = at + 1;
				waiting.insert(head.pid, unit.seq);
			}
		}
		let waited = |copy: &Queued<T>, pid: &Pid| waiting.get(pid).is_some_and(|&seq| copy.seq < seq);
		let due = |copy: &Queued<T>| {
			copy.led().is_some_and(|led| {
				(copy.needed() <= index && led.from <= index) || led.holds.iter().any(|pid| waited(copy, pid))
			})
		};
		let copies = self.copies().enumerate().filter(|(_, copy)| due(copy)).last();
		if let Some((at, _)) = copies
			&& let Some(lane) = heads.iter().position(|head| head.pid == Pid::PAT)
		{
			through[lane] = at + 1;
		}
		for (head, through) in heads.iter_mut().zip(through) {
			while head.at < through
				&& let Some(unit) = self.head(head)
			{
				let mut held = None;
				if !self.covered(unit, opens) {
					laid.extend(self.take(head, unit.remaining(), out));
					held = until;
				}
				self.finish(head, held, out);
			}
		}

		// Packets go as they were pushed, SI first and the program tables together where the first of
		// them stood, sent or covered.
		laid.sort_by_key(|laid| match laid.kind {
			Kind::Si => (0, laid.seq),
			Kind::Psi => (1, out.tables_seq.map_or(laid.seq, |seq| seq.min(laid.seq))),
			Kind::Media => (1, laid.seq),
		});
		for Laid {
			packets, completions, ..
		} in laid
		{
			out.packets.extend_from_slice(&packets);
			if !completions.is_empty() {
				out.completions
					.push((out.packets.len() / crate::packet::PACKET_SIZE - 1, completions));
			}
		}
	}

	/// Plan the packets and null positions together, against the actual transport clock.
	/// Decoder removal and the delivery deadline stay exact even between PCR grid points.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the checked rate bounds slot size and removals debit only previously admitted bytes"
	)]
	fn padded(&mut self, pace: Pace, out: &mut Slot<T>) -> Result<()> {
		let index = out.index;
		let rate = pace.rate;
		let first = pace.before(index);
		let count = (pace.before(index + 1) - first).max(1) as usize;
		let time = |position: usize| pace.time(first + position as u128) as i128 - PCR_INTERVAL.as_nanos() as i128;
		out.nulls = count - 1;
		let mut positions = Vec::new();
		let clock = out.clock.and_then(|pid| Some((pid, *self.buffer(pid)?)));
		let mut holding = self.holding();
		// A new multiplex rate changes Rsys from this slot on, and Bsys keeps the bytes it holds.
		let rsys = system_rate(rate);
		if let Some((empty, before)) = self.system
			&& before != rsys
		{
			let left = (empty - time(0)).max(0) as u128;
			self.system = Some((time(0) + (left * before).div_ceil(rsys) as i128, rsys));
		}
		// How long Bsys takes at Rsys to remove a packet.
		let hold = (crate::packet::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(rsys) as i128;
		// A lower rate's first slot may begin up to a packet of its own before this one ends,
		// so Rsys may fall as far as its floor anywhere in this slot. Every system packet must
		// fit Bsys as it would be had Rsys fallen at the slot's start, which at or below 40
		// Mb/s, where Rsys is its floor, is Bsys itself.
		let floor = system_rate(0);
		let mut floored = self
			.system
			.map(|(empty, rsys)| time(0) + ((empty - time(0)).max(0) as u128 * rsys).div_ceil(floor) as i128);
		let floor_hold = (crate::packet::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(floor) as i128;
		let floor_room = (BSYS * 8 * 1_000_000_000 / floor) as i128;
		// The transport buffer every slot's PCR rides and how long it holds the packet carrying
		// it, which each later slot's PCR may add to a busy stretch without the chance to wait.
		let clock_buffer = clock.map(|(pid, buffer)| (self.transport_buffer(pid), buffer.passes() as i128));
		// Tables that finish in this slot move the clock from the next one on, so what goes out
		// around them leaves room on the PID they name too.
		let moves = self.copies().filter_map(|unit| unit.led());
		let clock_buffers: FxHashMap<Pid, i128> = moves
			.filter_map(|led| Some((led.psi.clock, self.buffer(led.psi.clock)?)))
			.map(|(pid, buffer)| (self.transport_buffer(pid), buffer.passes() as i128))
			.chain(clock_buffer)
			.collect();
		// Only the head of each lane may go, so one per PID keeps decode order without walking all
		// future units at every transport position. A frame frees its decoder buffer part-way through
		// the slot only if it decodes within it.
		let mut heads = self.heads();
		let mut occupancy = self.occupancy(time(0) + 1);
		let mut removals: Vec<(u128, Pid, Option<usize>, usize)> = Vec::new();
		let within = |decode: u128| (time(0) + 1..=time(count)).contains(&(decode as i128));
		for &(pid, decode, held) in self.decoding.iter().filter(|&&(_, decode, _)| within(decode)) {
			removals.push((decode, pid, None, held));
		}
		for (&pid, lane) in &self.lanes {
			let decoding = |unit: &&Queued<T>| unit.timing.decode as i128 <= time(count);
			for (at, unit) in lane.iter().take_while(decoding).enumerate() {
				for (decode, bytes) in unit.frames().filter(|&(decode, _)| within(decode)) {
					removals.push((decode, pid, Some(at), bytes));
				}
			}
		}
		removals.sort_by_key(|event| event.0);
		let mut removals = removals.into_iter().peekable();
		let mut ready: BinaryHeap<Reverse<(u128, usize)>> = heads
			.iter()
			.enumerate()
			.filter_map(|(lane, head)| {
				let unit = self.head(head)?;
				(self.release(unit) <= index).then_some(Reverse((unit.turn(), lane)))
			})
			.collect();
		let mut waiting: BinaryHeap<Reverse<(i128, usize)>> = BinaryHeap::new();
		let mut position = 0;
		loop {
			// The next slot starts at time(count). Settle through that boundary
			// even when padding jumps straight past the remaining positions.
			let now = time(position.min(count));
			while let Some((_, pid, unit, held)) = removals.next_if(|event| event.0 as i128 <= now) {
				let held = match unit {
					Some(at) => {
						let lane = self.lanes.get_mut(&pid);
						let unit = lane.and_then(|lane| lane.get_mut(at)).ok_or(Error::Packets)?;
						let take = held.min(unit.held);
						unit.held -= take;
						take
					}
					None => held,
				};
				*occupancy.entry(pid).or_default() -= held;
			}
			if position >= count {
				break;
			}
			while waiting.peek().is_some_and(|Reverse((at, _))| *at <= now) {
				let Reverse((_, lane)) = waiting.pop().ok_or(Error::Packets)?;
				let unit = heads.get(lane).and_then(|head| self.head(head)).ok_or(Error::Packets)?;
				ready.push(Reverse((unit.turn(), lane)));
			}
			let mut emitted = false;
			// The slot's PCR opens it. Its PID's next packet carries it there when it can go
			// out at once, which spares the slot a clock packet; the other PIDs wait a position.
			let mut passed = Vec::new();
			while let Some(Reverse((by, lane))) = ready.pop() {
				work(1);
				let head = heads.get_mut(lane).ok_or(Error::Packets)?;
				let unit = self.head(head).ok_or(Error::Packets)?;
				// First tables that finish past the first slot hold back what was released beside
				// them.
				if holding.get(&unit.pid).is_some_and(|&seq| seq < unit.seq) || self.release(unit) > index {
					passed.push(Reverse((by, lane)));
					continue;
				}
				// A copy of tables the receiver still holds in Bsys is done where it stands, so copies of
				// one version go out at least a Bsys drain apart.
				if self.covered(unit, now) {
					if self.finish(head, None, out) {
						holding = self.holding();
					}
					if let Some(unit) = self.head(head)
						&& self.release(unit) <= index
					{
						ready.push(Reverse((unit.turn(), lane)));
					}
					// What it held back may go at this position.
					ready.extend(passed.drain(..));
					continue;
				}
				let rest = unit
					.packets
					.get(unit.sent * crate::packet::PACKET_SIZE..)
					.unwrap_or_default();
				let next: &crate::packet::TsPacket = rest.first_chunk().ok_or(Error::Packets)?;
				let opening = match position {
					0 => match clock.filter(|&(clock, _)| self::pid(next) == clock) {
						Some(_) => with_pcr(rest, self.on_wire(out.pcr)),
						None => None,
					},
					_ => None,
				};
				if position == 0 && opening.is_none() {
					passed.push(Reverse((by, lane)));
					continue;
				}
				let packet = match &opening {
					Some(rest) => rest.first_chunk().ok_or(Error::Packets)?,
					None => next,
				};
				let pid = self::pid(packet);
				// The first PES or section byte waits, with its TS header and pointer just before it.
				if let Some((place, prefix)) = unit.place
					&& packet[1] & 0x40 != 0
				{
					let header = (crate::packet::PACKET_SIZE - payload(packet).len() + prefix) as u128;
					let at = place as i128 - (header * 8 * 1_000_000_000 / u128::from(rate)) as i128;
					if now < at {
						waiting.push(Reverse((at, lane)));
						continue;
					}
				}
				let (buffer, tb) = (head.buffer, head.transport);
				let duration = buffer.as_ref().map_or(0, Buffer::passes);
				let (last, since) = self.transport.get(&tb).copied().unwrap_or((now, now));
				// A receiver reads time off the PCR, to a system clock tick, so the buffer counts as
				// empty only once its last packet has left a tick before this one arrives.
				let empty = last + TICK <= now;
				let since = if empty { now } else { since };
				let drained = last.max(now) + duration as i128;
				if let Some(buffer) = buffer {
					let capacity = buffer.capacity();
					if drained - now > capacity as i128 {
						let ready = drained - capacity as i128;
						waiting.push(Reverse((ready, lane)));
						continue;
					}
					// The next slot's mandatory clock packet must fit even at a full buffer.
					if clock_buffers.contains_key(&tb) && drained > time(count) + capacity as i128 - duration as i128 {
						continue;
					}
				}
				// Video's payload goes on from MB into EB at Rbx as it leaves the transport
				// buffer, its PES header discarded, so only payload counts against the leak. MB
				// runs up to BSmux ahead of the leak, 4 ms of the larger of Rbx and 2 Mb/s: the
				// room 2.14.3.1 gives it for the multiplex's other PIDs, so the leak never idles
				// while they take a few positions, and BSoh is left for the PES headers.
				let leak = buffer.and_then(|buffer| buffer.leak).map(|leak| {
					let free = last.max(now);
					let from = self.mb.get(&pid).copied().unwrap_or(free).max(free);
					let bits = elementary(packet).len() as u128 * 8 * 1_000_000_000;
					let leaked = from + bits.div_ceil(u128::from(leak)) as i128;
					let room = 4_000_000 * u128::from(leak.max(2_000_000)) / u128::from(leak);
					(leaked, room as i128)
				});
				if let Some((leaked, capacity)) = leak
					&& leaked - now > capacity
				{
					waiting.push(Reverse((leaked - capacity, lane)));
					continue;
				}
				// No byte leaves the transport buffer before it has arrived: below Rx, the
				// multiplex rate decides when the packet's last byte gets there.
				let arrived = drained.max(time(position + 1));
				let done = leak.map_or(arrived, |(leaked, _)| arrived.max(leaked));
				// TBsys passes a system packet whole into Bsys, each byte as it leaves (2.4.2.3),
				// and Bsys empties at Rsys whenever it holds one, so it holds the most as the
				// packet's last byte gets there. Past BSsys at the floor the packet waits for Bsys
				// to drain: from the time this gives, it fits whatever TBsys then holds. With the
				// clock on TBsys, the next slot's clock packet must fit after it, or it waits for
				// the next slot, as starting later in this one leaves more at its end.
				let bsys = (tb == Pid::PAT).then(|| {
					let before = self.system.map_or(i128::MIN, |(empty, _)| empty);
					let empty = before.max(last.max(now)) + hold;
					let floor_before = floored.unwrap_or(i128::MIN);
					let floor_empty = floor_before.max(last.max(now)) + floor_hold;
					let clocked = clock_buffers.contains_key(&Pid::PAT)
						&& (floor_empty - time(count)).max(0) as u128 * floor
							> (BSYS - crate::packet::PACKET_SIZE as u128) * 8 * 1_000_000_000;
					let ready = match floor_empty - arrived > floor_room {
						true => Some(floor_before + floor_hold - duration as i128 - floor_room),
						false => clocked.then_some(time(count)),
					};
					(empty, floor_empty, ready)
				});
				if let Some((_, _, Some(ready))) = bsys {
					waiting.push(Reverse((ready, lane)));
					continue;
				}
				// A transport buffer must empty at least once a second (2.4.2.3), so a PID kept
				// busy that long waits for it to. Every later slot's clock packet that arrives
				// before the buffer empties extends the stretch without the chance to wait.
				let mut busy = arrived;
				if let Some(&duration) = clock_buffers.get(&tb) {
					let mut next = index + 1;
					while busy - since <= TB_EMPTY.as_nanos() as i128 {
						let start = (pace.before(next) - first) as usize;
						if busy + TICK <= time(start) {
							break;
						}
						busy = (busy.max(time(start)) + duration).max(time(start + 1));
						next += 1;
					}
				}
				if busy - since > TB_EMPTY.as_nanos() as i128 {
					waiting.push(Reverse((last + TICK, lane)));
					continue;
				}
				let size = unit.decoder(buffer);
				let bytes = size.map_or(0, |_| payload(packet).len());
				if let Some(size) = size
					&& occupancy.get(&pid).copied().unwrap_or(0) + bytes > size
				{
					if let Some(event) = removals.peek() {
						let ready = event.0 as i128;
						waiting.push(Reverse((ready, lane)));
					}
					continue;
				}
				if !self.ended && unit.bound() && done > unit.decode_at(unit.sent) as i128 {
					return Err(self.missed(unit, index, rate));
				}
				self.transport.insert(tb, (arrived, since));
				if let Some((empty, floor_empty, _)) = bsys {
					self.system = Some((empty, rsys));
					floored = Some(floor_empty);
				}
				if let Some((leaked, _)) = leak {
					self.mb.insert(pid, leaked);
				}
				positions.push(position);
				self.begin(head, out);
				let queued = self.lanes.get_mut(&head.pid);
				let unit = queued
					.and_then(|queued| queued.get_mut(head.at))
					.ok_or(Error::Packets)?;
				let from = unit.sent * crate::packet::PACKET_SIZE;
				// A packet carrying the PCR takes the clock packet's position, any other a null's.
				match opening {
					Some(rest) => {
						let mut packets = BytesMut::from(std::mem::take(&mut unit.packets));
						packets.truncate(from);
						packets.extend_from_slice(&rest);
						unit.packets = packets.freeze();
						out.clocked = true;
					}
					None => out.nulls -= 1,
				}
				unit.sent += 1;
				let packet = unit.packets.get(from..from + crate::packet::PACKET_SIZE);
				out.packets.extend_from_slice(packet.ok_or(Error::Packets)?);
				let completions = unit.completed();
				if !completions.is_empty() {
					out.completions.push((positions.len() - 1, completions));
				}
				if unit.last_decode() as i128 > now {
					unit.held += bytes;
					*occupancy.entry(unit.pid).or_default() += bytes;
				}
				if unit.remaining() == 0 && self.finish(head, self.system.map(|(empty, _)| empty), out) {
					holding = self.holding();
				}
				if let Some(unit) = self.head(head)
					&& self.release(unit) <= index
				{
					ready.push(Reverse((unit.turn(), lane)));
				}
				emitted = true;
				break;
			}
			ready.extend(passed);
			if position == 0 && !emitted {
				// A clock packet of its own opens the slot, and its PID's transport buffer
				// takes it first.
				if let Some((tb, duration)) = clock_buffer {
					let (free, since) = self.transport.entry(tb).or_insert((time(0), time(0)));
					if *free + TICK <= time(0) {
						*since = time(0);
					}
					let start = (*free).max(time(0));
					*free = (start + duration).max(time(1));
					// From TBsys it goes on into Bsys, as a table would.
					if tb == Pid::PAT {
						let before = self.system.map_or(i128::MIN, |(empty, _)| empty);
						self.system = Some((before.max(start) + hold, rsys));
						floored = Some(floored.unwrap_or(i128::MIN).max(start) + floor_hold);
					}
				}
				position = 1;
			} else if emitted {
				position += 1;
			} else if let Some(Reverse((next, _))) = waiting.peek() {
				// Nothing can use intervening null positions. Jump to the first packet at the
				// receiver event instead of scanning the multiplex rate's worth of padding.
				let packet = pace.packet_at((*next + PCR_INTERVAL.as_nanos() as i128).max(0) as u128);
				position = (packet.saturating_sub(first) as usize).max(position + 1);
			} else {
				position = count;
			}
		}
		let end = time(count);
		let missed = |unit: &&Queued<T>| unit.bound() && unit.remaining() > 0 && unit.by_at(unit.sent) as i128 <= end;
		if !self.ended
			&& let Some(unit) = (self.lanes.values())
				.flat_map(|lane| lane.iter().take_while(|unit| unit.needed() <= index + 1).filter(missed))
				.min_by_key(|unit| unit.seq)
		{
			return Err(self.missed(unit, index, rate));
		}
		// The first of a lane still to begin trails the furthest.
		let opens = time(0).max(0) as u128;
		let trails = |unit: &&Queued<T>| unit.begin <= opens;
		if !self.ended
			&& let Some(unit) = (self.lanes.values())
				.filter_map(|lane| lane.iter().find(|unit| unit.sent == 0).filter(trails))
				.min_by_key(|unit| unit.seq)
		{
			return Err(self.missed(unit, index, rate));
		}
		self.busy_slots = if out.nulls > 0 { 0 } else { self.busy_slots + 1 };
		out.positions = Some(positions);
		Ok(())
	}

	/// The error for `unit`, which misses its deadline at `rate`, naming what would carry it: the
	/// delay at which it goes as far ahead as its decoder buffer holds, where the window cut it
	/// short, else a faster multiplex. No delay sends a placed unit sooner.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "deadline estimates widen the packet count and rate before scaling"
	)]
	fn missed(&self, unit: &Queued<T>, index: u128, rate: u64) -> Error {
		// Every slot since the last with a spare null position went out full, so the packets
		// released by now and still unsent built up over that stretch alone. Units not yet
		// released are the delay's lookahead, not a deficit.
		let backlog: u128 = self
			.units()
			.filter(|unit| self.release(unit) <= index)
			.map(|unit| unit.remaining() as u128)
			.sum();
		let elapsed = (self.busy_slots + 1) * PCR_INTERVAL.as_nanos();
		let needed =
			u128::from(rate) + (backlog * crate::packet::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(elapsed);
		let pid = unit.pid;
		let reach = self
			.buffer(pid)
			.filter(|buffer| buffer.size.is_some() && unit.place.is_none())
			.map(|buffer| slot(buffer.reach))
			.filter(|&reach| reach > self.window);
		match reach {
			Some(reach) => Error::Late {
				pid,
				rate,
				needed,
				delay: PCR_INTERVAL * u32::try_from(reach).unwrap_or(u32::MAX),
			},
			None => Error::Rate { pid, rate, needed },
		}
	}
}

#[cfg(test)]
mod test;
