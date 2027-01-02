//! Lays a TS export's packets onto its PCR grid.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rustc_hash::FxHashMap;

use crate::Pid;
use crate::engine::{self, Refused};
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
	/// The mux rate would leave no room for tables or media, or exceed the supported output rate:
	/// [`MIN_MUX_RATE`] to [`MAX_MUX_RATE`] are taken.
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
	/// The allocator refused memory to the schedule's core, part-way through what was asked. The
	/// timeline has ended, and every later call that queues or lays packets returns this too, until
	/// [`Schedule::clear`].
	OutOfMemory,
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
			Self::OutOfMemory => f.write_str("out of memory"),
		}
	}
}

impl std::error::Error for Error {}

impl Error {
	fn of(refused: Refused) -> Self {
		match refused {
			Refused::Full => Self::OutOfMemory,
			Refused::Skip => Self::Skip,
			Refused::Packets => Self::Packets,
			Refused::MuxRate(rate) => Self::MuxRate(rate),
			Refused::Buffer(pid) => Self::Buffer(Pid(pid)),
			Refused::FrameRange(pid) => Self::FrameRange(Pid(pid)),
			Refused::Frame { pid, largest, size } => Self::Frame {
				pid: Pid(pid),
				largest,
				size,
			},
			Refused::Unit {
				pid,
				elementary,
				bytes,
				size,
			} => Self::Unit {
				pid: Pid(pid),
				elementary,
				bytes,
				size,
			},
			Refused::Late {
				pid,
				rate,
				needed,
				reach,
			} => Self::Late {
				pid: Pid(pid),
				rate,
				needed,
				delay: PCR_INTERVAL.saturating_mul(u32::try_from(reach).unwrap_or(u32::MAX)),
			},
			Refused::Rate { pid, rate, needed } => Self::Rate {
				pid: Pid(pid),
				rate,
				needed,
			},
			Refused::Hold { pid, hold, limit } => Self::Hold {
				pid: Pid(pid),
				hold: duration(hold),
				limit: duration(limit),
			},
			Refused::Blocked(pid) => Self::Blocked(Pid(pid)),
			Refused::Shared(pid) => Self::Shared(Pid(pid)),
		}
	}
}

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
/// How often the grid repeats the program tables on its own (`Planner::repeat` in `admit.rt`): a fifth of
/// [`TABLE_LIMIT`], so neither a busy slot nor a lull in the copies the media leads stretches the
/// gap past it.
const TABLE_REPEAT: Duration = Duration::from_millis(100);
// schedule.rt counts both in slots.
const _: () = assert!(TABLE_REPEAT.as_nanos() == 4 * PCR_INTERVAL.as_nanos());
const _: () = assert!(TABLE_LIMIT.as_nanos() == 20 * PCR_INTERVAL.as_nanos());
/// One packet in bits per second of slots: `rate` bits per second fills slot `index` up to
/// `index * rate / PACKET` packets since the start of the timeline, so no slot rounds on
/// its own.
pub const PACKET: u64 = crate::packet::PACKET_SIZE as u64 * 8 * SLOTS_PER_SECOND;
/// The lowest multiplex rate a schedule pads to: a clock packet a slot, and a PAT and a PMT of one
/// packet each every 500 ms, the longest TR 101 290 allows. At a little over the clock alone, what is
/// queued would go out a packet at a time behind hours of padding.
///
/// It leaves other media next to nothing. Raise a rate that a sender declares to two packets a slot
/// (2 * [`PACKET`]), so each has room for one beside the clock.
pub const MIN_MUX_RATE: u64 = PACKET + 2 * PACKET * TABLE_LIMIT_PER_SECOND / SLOTS_PER_SECOND;
/// How many times a second [`TABLE_LIMIT`] comes round.
const TABLE_LIMIT_PER_SECOND: u64 = (Duration::from_secs(1).as_nanos() / TABLE_LIMIT.as_nanos()) as u64;
/// Maximum output bitrate supported by the multiplex scheduler.
pub const MAX_MUX_RATE: u64 = 1_000_000_000;

/// The most of a packet a decoder buffer can receive: everything after its 4-byte header.
pub const PAYLOAD: usize = crate::packet::PACKET_SIZE - 4;
/// The system clock in Hz, the unit of a PCR.
const SYSTEM_CLOCK: u128 = 27_000_000;

/// The grid slot a unit whose last byte has to arrive by `by` must be sent by: the
/// slot's bytes are timed up to its boundary.
pub fn slot(by: Duration) -> u128 {
	engine::slot_at(by.as_nanos())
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
	engine::reaches(buffer.map(Buffer::held), window)
}

// Keep the public timing constants and the integer grid in schedule.rt in lockstep.
const _: () = assert!(PCR_INTERVAL.as_nanos() == 25_000_000 && crate::clock::PCR_OFFSET == 10);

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
	Duration::from_secs(engine::origin_secs(window.as_nanos()))
}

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
pub struct Pace(engine::Phase);

impl Pace {
	/// Multiplex rate in bits per second.
	pub fn rate(&self) -> u64 {
		self.0.rate
	}

	/// When slot `index`'s first byte goes out, before backing off one slot like its PCR.
	pub fn opens(&self, index: u128) -> Duration {
		duration(engine::opens_at(self.0, index.min(slot(Duration::MAX))))
	}

	/// An offset that keeps slot `index`'s byte-timed start at or after its settlement: its first
	/// byte trails its boundary by less than a packet at the rate, or for the first slot, by less
	/// than one at the rate it took over from.
	pub fn hold(&self, index: u128) -> Duration {
		duration(engine::trails(self.0, index))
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
		duration(engine::through(1, PAYLOAD as u64, Some(self.rate), self.leak))
	}

	fn held(&self) -> engine::Buffer {
		engine::Buffer {
			rx: engine::Rx {
				rate: self.rate,
				leak: self.leak,
				transport: self.transport,
			},
			size: self.size,
			reach: slot(self.reach),
		}
	}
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

/// The most the PESs of one PID ask of a padded multiplex ([`Schedule::fits`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Demand {
	/// The PID, whose [`Buffer`] bounds how fast they go out.
	pub pid: Pid,
	/// The whole slots each has to go out in, from its release to its decode time: at least one, or
	/// none can be promised to fit.
	///
	/// Its decoder buffer must have room for it all that while, beside the PESs released before it: a
	/// PES that waits for one to decode has fewer.
	pub slots: u128,
	/// The packets each takes and the time until the next decodes, over and over.
	pub cycle: Vec<(usize, Duration)>,
}

impl Demand {
	fn parts(&self) -> Vec<engine::Pes> {
		(self.cycle.iter())
			.map(|&(packets, until)| engine::Pes {
				packets: packets as u64,
				secs: until.as_secs(),
				nanos: until.subsec_nanos(),
			})
			.collect()
	}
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

/// One version of the program tables. A copy that has to go out carries the version it was led
/// with ([`Schedule::lead`]), and the grid repeats the last one put in force.
#[derive(Debug, PartialEq, Eq)]
pub struct Psi {
	packets: Bytes,
	flagged: Option<Bytes>,
	clock: Pid,
	/// The PIDs of its packets, which all enter TBsys.
	pids: Vec<u16>,
	/// The streams its PMTs list whose data a receiver holds for longer than 1 s.
	holds: Vec<engine::Stay>,
}

impl Psi {
	/// The tables `packets` carry (the PAT, then the PMT), naming `clock` as the program clock's PID.
	pub fn new(packets: Vec<u8>, clock: Pid) -> Result<Self> {
		let parsed = engine::parse_psi(&packets).map_err(Error::of)?;
		let mut pids = Vec::new();
		pids.try_reserve_exact(parsed.pids().len())
			.map_err(|_| Error::OutOfMemory)?;
		pids.extend_from_slice(parsed.pids());
		let mut holds = Vec::new();
		holds
			.try_reserve_exact(parsed.holds().len())
			.map_err(|_| Error::OutOfMemory)?;
		holds.extend_from_slice(parsed.holds());
		Ok(Self {
			packets: packets.into(),
			flagged: None,
			clock,
			pids,
			holds,
		})
	}

	/// Send `packets`, the same tables on the same PIDs flagging a break, as their first copy: the one
	/// after a switch to another identity. Lead clones of one [`Arc`], as each new one flags its own.
	pub fn with_break(mut self, packets: Vec<u8>) -> Result<Self> {
		engine::check_break(&packets, &self.pids).map_err(Error::of)?;
		self.flagged = Some(packets.into());
		Ok(self)
	}

	/// The PID every slot's clock rides once they have gone out.
	pub fn clock(&self) -> Pid {
		self.clock
	}

	#[cfg(test)]
	pub(crate) fn holds_for_test(&self) -> Vec<(u64, u32, u16)> {
		self.holds.iter().map(|s| (s.secs, s.nanos, s.pid)).collect()
	}
}

/// Program tables to go out ahead of the next unit pushed ([`Schedule::lead`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tables {
	/// The version to send.
	pub psi: Arc<Psi>,
	/// The multiplex rate from the slot after the one they finish in, [`MIN_MUX_RATE`] to
	/// [`MAX_MUX_RATE`].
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

/// The bytes of a unit still to go out, or of a copy of tables part-way out.
struct Payload<T> {
	packets: Bytes,
	/// How many packets before them have gone out.
	gone: usize,
	/// The caller's data, for once its last packet is out.
	completions: Vec<T>,
}

/// The bytes of a version of tables, which its copies share.
enum Version {
	Psi(Arc<Psi>),
	Si(Bytes),
}

/// How often a table due `every` so long repeats, in slots.
fn period(every: Duration) -> u128 {
	slot(every).max(1)
}

/// The PID of a packet, which aligned runs and clock packets are whole ones of.
#[cfg(test)]
fn pid(packet: &[u8]) -> Pid {
	match packet {
		&[_, high, low, ..] => Pid::field([high, low]),
		_ => Pid::NULL,
	}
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
	system: Vec<u16>,
	/// A completed unit's position in `packets` and the frames it carries.
	completions: Vec<(usize, Vec<T>)>,
}

/// Wire packet count through each completed unit, paired with its caller data.
pub type Completions<T> = VecDeque<(usize, Vec<T>)>;

impl<T> Slot<T> {
	#[cfg(test)]
	pub(crate) fn positions_for_test(&self) -> Option<&[usize]> {
		self.positions.as_deref()
	}

	#[cfg(test)]
	pub(crate) fn system_for_test(&self) -> &[u16] {
		&self.system
	}

	#[cfg(test)]
	pub(crate) fn completions_for_test(&self) -> Vec<(usize, Vec<T>)>
	where
		T: Clone,
	{
		self.completions.clone()
	}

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
	pub fn layout(
		&mut self,
		clock: &crate::packet::TsPacket,
		null: &crate::packet::TsPacket,
	) -> (Vec<u8>, Completions<T>) {
		let pkt_count = self.packets.len() / crate::packet::PACKET_SIZE;
		let count = usize::from(!self.clocked)
			.saturating_add(pkt_count)
			.saturating_add(self.nulls);
		let finish = |positions: &[usize], completions: Vec<(usize, Vec<T>)>| {
			if completions.is_empty() {
				return Completions::new();
			}
			let mut completions: Vec<_> = completions
				.into_iter()
				.map(|(packet, completions)| {
					// The core gives each packet its position, and completions name those packets.
					debug_assert!(packet < positions.len(), "a unit completes outside its slot");
					let through = positions.get(packet).map_or(count, |at| at.saturating_add(1));
					(through, completions)
				})
				.collect();
			completions.sort_unstable_by_key(|(through, _)| *through);
			Completions::from(completions)
		};
		let mut out = vec![0u8; count.saturating_mul(crate::packet::PACKET_SIZE)];
		if let Some(positions) = &self.positions {
			let written = engine::layout_padded(
				&self.packets,
				positions,
				clock,
				null,
				self.clocked,
				self.nulls,
				&mut out,
			);
			// The core plans every position inside the slot; one past its end would drop a packet.
			debug_assert_eq!(written, count, "a packet is placed outside its slot");
			debug_assert_eq!(positions.len(), pkt_count, "a packet has no place in its slot");
			return (out, finish(positions, std::mem::take(&mut self.completions)));
		}
		let mut positions = vec![0usize; if self.completions.is_empty() { 0 } else { pkt_count }];
		if engine::layout_unpadded(
			&self.packets,
			&self.system,
			clock,
			null,
			self.nulls,
			&mut out,
			&mut positions,
		) {
			return (out, finish(&positions, std::mem::take(&mut self.completions)));
		}
		// Fallback for slots carrying > 512 media packets or > 30 distinct PIDs.
		let packets = self.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		let mut links = vec![0usize; pkt_count];
		let mut order = vec![0; pkt_count.saturating_add(self.nulls)];
		let mut lanes = vec![engine::Turns::new(); pkt_count.saturating_add(2)];
		let clock_pid = u16::from_be_bytes([clock[1], clock[2]]) & 0x1fff;
		engine::arrange(
			&self.packets,
			clock_pid,
			&self.system,
			&mut links,
			&mut lanes,
			&mut order,
		);
		out.clear();
		out.extend_from_slice(clock);
		for (at, &packet) in (1usize..).zip(&order) {
			match packets.get(packet) {
				Some(bytes) => {
					if let Some(position) = positions.get_mut(packet) {
						*position = at;
					}
					out.extend_from_slice(bytes);
				}
				None => out.extend_from_slice(null),
			}
		}
		(out, finish(&positions, std::mem::take(&mut self.completions)))
	}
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
	/// What is queued on each PID and how the receiver's buffers take it, all but the bytes.
	core: engine::Planner,
	/// How far its timeline runs ahead of the media's ([`origin`]).
	origin: Duration,
	/// By sequence number.
	units: FxHashMap<u64, Payload<T>>,
	/// The tables that the core still names, in the order of their names.
	versions: Vec<(u64, Version)>,
	/// The error that ended the timeline: one from laying out a slot, which left that slot part-way, or a
	/// lack of memory anywhere.
	failed: Option<Error>,
	/// The frames the next unit pushed carries ([`Self::complete`]).
	completions: Vec<T>,
}

impl<T> Schedule<T> {
	/// Create an unpadded schedule with the given maximum send-ahead window.
	pub fn new(window: Duration) -> Self {
		let origin = origin(window);
		Self {
			core: engine::Planner::new(slot(window), origin.as_nanos()),
			origin,
			units: FxHashMap::default(),
			versions: Vec::new(),
			failed: None,
			completions: Vec::new(),
		}
	}

	/// Open the timeline for a reader that has no program clock yet: no placed unit or SI goes out
	/// until a PCR interval has followed the first tables, so the reader can
	/// place every one. A timeline that continues a clock the reader already has needs none.
	pub fn open(&mut self) {
		self.core.open();
	}

	/// Whether every source has ended, so what is queued still goes out, late if it must.
	/// A source that resumes (a same-identity return) holds its deadlines again.
	pub fn set_ended(&mut self, ended: bool) {
		self.core.end(ended);
	}

	/// Whether every source has ended ([`Self::set_ended`]).
	pub fn ended(&self) -> bool {
		self.core.ended()
	}

	/// Pad to `rate` bits per second, [`MIN_MUX_RATE`] to [`MAX_MUX_RATE`], from the next slot on, or
	/// stop padding. A rate that takes over from another once slots have gone out counts on from its
	/// last byte ([`Pace`]).
	pub fn set_rate(&mut self, rate: Option<u64>) -> Result<()> {
		self.core.set_rate(rate).map_err(Error::of)
	}

	/// Pad to at least `rate` from the next slot on, and keep every copy of the tables still to
	/// go out from putting a slower rate back in force. Unlike a rate the tables carry
	/// ([`Self::lead`]), a raise only adds room, so it waits for no boundary. Unpadded output and
	/// tables that end the padding stay as they are.
	pub fn raise_rate(&mut self, rate: u64) -> Result<()> {
		self.core.raise_rate(rate).map_err(Error::of)
	}

	/// Hold the packets on `pid` to `buffer`, whose transport buffer must hold more than one packet.
	/// The PIDs of tables keep to [`Buffer::SYSTEM`], and an SI table's takes no other.
	pub fn set_buffer(&mut self, pid: Pid, buffer: Buffer) -> Result<()> {
		self.core.set_buffer(pid.as_u16(), buffer.held()).map_err(Error::of)
	}

	/// Count every slot's clock packet, which rides on `pid`, against that PID's transport
	/// buffer until tables name another. Unpadded admission retains at least one media packet per
	/// slot.
	pub fn set_clock(&mut self, pid: Pid) {
		self.core.ride(pid.as_u16());
	}

	/// Forget the buffers of `pid`, which carries no stream any more, so one that takes it
	/// over goes out under its own.
	pub fn forget(&mut self, pid: Pid) {
		self.core.forget(pid.as_u16());
	}

	/// Whether a unit on `pid` is still to go out.
	pub fn holds(&self, pid: Pid) -> bool {
		self.core.holds(pid.as_u16())
	}

	/// The version of tables that the core names `id`.
	fn version(&self, id: u64) -> Option<&Version> {
		let at = self.versions.binary_search_by_key(&id, |&(id, _)| id).ok()?;
		self.versions.get(at).map(|(_, version)| version)
	}

	/// Keep the bytes of the version just named `id`, and drop those the core no longer names.
	fn store(&mut self, id: u64, version: Version) -> Result<()> {
		if self.versions.try_reserve(1).is_err() {
			self.failed = Some(Error::OutOfMemory);
			return Err(Error::OutOfMemory);
		}
		self.versions.push((id, version));
		if self.versions.len() > self.core.versions() {
			self.versions.retain(|&(id, _)| self.core.knows(id));
		}
		Ok(())
	}

	/// Fail if the core ran out of memory, which may have left it part-way through a change.
	fn intact(&self) -> Result<()> {
		match &self.failed {
			Some(Error::OutOfMemory) => Err(Error::OutOfMemory),
			_ => Ok(()),
		}
	}

	/// What the core made of a change, ending the timeline if it ran out of memory.
	fn settle<R>(&mut self, result: std::result::Result<R, Refused>) -> Result<R> {
		if matches!(result, Err(Refused::Full)) {
			self.failed = Some(Error::OutOfMemory);
		}
		result.map_err(Error::of)
	}

	/// The core's name for `psi`: one for each [`Arc`], as another of the same tables flags its own break.
	fn name(&mut self, psi: &Arc<Psi>) -> Result<u64> {
		let known = || {
			self.versions.iter().rev().filter_map(|(id, version)| match version {
				Version::Psi(psi) => Some((*id, psi)),
				Version::Si(_) => None,
			})
		};
		if let Some((id, _)) = known().find(|(_, known)| Arc::ptr_eq(known, psi)) {
			return Ok(id);
		}
		let same = known().find(|(_, known)| *known == psi).map(|(id, _)| id);
		let flagged = psi.flagged.as_deref().unwrap_or_default();
		let id = (self.core).name(same, psi.clock.as_u16(), &psi.packets, flagged, &psi.holds);
		let id = self.settle(id)?;
		self.store(id, Version::Psi(psi.clone()))?;
		Ok(id)
	}

	/// Set the SI table `key` (its PID and table ID) to `si` from `at` on the schedule's timeline,
	/// never earlier. A version set later takes over from it, in time and on the wire: no copy of
	/// one follows a copy of the next. It repeats only while media goes out. With nothing queued to run
	/// the grid, versions are taken to come in step with the media: one superseded further before the
	/// newest than the window and the second a gap is backfilled by is dropped, never to go out.
	pub fn set_si(&mut self, key: SiKey, si: Si, at: Duration) -> Result<()> {
		self.intact()?;
		let (pid, table) = (key.0.as_u16(), key.1);
		let latest = self.core.si_latest(pid, table).and_then(|id| self.version(id));
		let fresh = !matches!(latest, Some(Version::Si(latest)) if *latest == si.packets);
		let every = si.period.map(period);
		let id = (self.core).set_si(pid, table, &si.packets, fresh, every, at.as_nanos());
		if let Some(id) = self.settle(id)? {
			self.store(id, Version::Si(si.packets.into()))?;
		}
		Ok(())
	}

	/// Change how often the SI table `key` repeats, if it is set: every slot at most.
	pub fn retime_si(&mut self, key: SiKey, every: Duration) {
		self.core.retime_si(key.0.as_u16(), key.1, period(every));
	}

	/// Stop sending the SI table `key`.
	pub fn forget_si(&mut self, key: SiKey) {
		self.core.forget_si(key.0.as_u16(), key.1);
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
	///
	/// Without memory for them the timeline ends: the push they lead and every [`Self::advance`]
	/// return [`Error::OutOfMemory`], so no unit goes out without its tables.
	pub fn lead(&mut self, tables: Tables) {
		// The next push or slot reports the failure.
		if let Err(err) = self.try_lead(&tables) {
			self.failed.get_or_insert(err);
		}
	}

	fn try_lead(&mut self, tables: &Tables) -> Result<()> {
		self.intact()?;
		let id = self.name(&tables.psi)?;
		let mut added = Vec::new();
		if !tables.added.is_empty() {
			added
				.try_reserve_exact(tables.added.len())
				.map_err(|_| Error::OutOfMemory)?;
			for pid in &tables.added {
				added.push(pid.as_u16());
			}
		}
		let led = self.core.lead(id, tables.rate, &added);
		self.settle(led.map_err(|_| Refused::Full))
	}

	/// Announce `psi`, a program with no streams left, on the running clock. There is no media
	/// deadline for this copy, so even a low-rate output can take several slots to send it.
	/// Before the first slot there is no clock to carry it, and nothing is queued.
	pub fn clock_only(&mut self, psi: Arc<Psi>) -> Result<()> {
		self.intact()?;
		let id = self.name(&psi)?;
		let queued = self.core.clock_only(id);
		self.settle(queued)
	}

	/// Queue `unit`, behind any [`Self::lead`] tables.
	///
	/// An error queues nothing: the unit is refused, with the data attached to it
	/// ([`Self::complete`]), and the tables wait for the next. [`Error::Hold`], [`Error::Unit`],
	/// [`Error::Frame`], [`Error::FrameRange`], [`Error::Packets`] and [`Error::Blocked`] are about this
	/// unit and its PID alone, so the export goes on without it: drop a remote sender's rather than
	/// fail everyone else's. A unit placed far ahead still keeps its PID silent until then.
	/// [`Error::OutOfMemory`] ends the timeline instead.
	pub fn push(&mut self, unit: Unit) -> Result<()> {
		let completions = std::mem::take(&mut self.completions);
		self.intact()?;
		let (by, decode, place) = match unit.due {
			Due::By(Timing { by, decode }) => (by, decode, None),
			Due::At { at, decode } => (decode.max(at), decode, Some(at.as_nanos())),
		};
		let arrival = engine::Arrival {
			pid: unit.pid.as_u16(),
			by: by.as_nanos(),
			decode: decode.as_nanos(),
			place,
			prefix: unit.prefix,
			keyframe: unit.keyframe,
		};
		let mut frames = Vec::new();
		if !unit.frames.is_empty() {
			if frames.try_reserve_exact(unit.frames.len()).is_err() {
				self.failed = Some(Error::OutOfMemory);
				return Err(Error::OutOfMemory);
			}
			for frame in &unit.frames {
				frames.push(engine::Framed {
					secs: frame.decode.as_secs(),
					bytes: frame.bytes,
					nanos: frame.decode.subsec_nanos(),
				});
			}
		}
		let pushed = self.core.push(arrival, &unit.packets, &frames);
		if let Some(seq) = self.settle(pushed)? {
			if self.units.try_reserve(1).is_err() {
				self.failed = Some(Error::OutOfMemory);
				return Err(Error::OutOfMemory);
			}
			let payload = Payload {
				packets: unit.packets.into(),
				gone: 0,
				completions,
			};
			self.units.insert(seq, payload);
		}
		Ok(())
	}

	/// Whether a unit, or tables a caller led, are still to go out.
	pub fn queued(&self) -> bool {
		self.core.queued()
	}

	/// Whether nothing is left to lay out: every unit sent, the clock past its decode time, and every
	/// SI version that took over by then sent, though an opening held it back.
	pub fn is_empty(&self) -> bool {
		self.core.is_empty()
	}

	/// PIDs whose next packet continues a PES or section already on the wire.
	pub fn interrupted(&self) -> impl Iterator<Item = Pid> {
		let mut from = (0, 0);
		std::iter::from_fn(move || {
			let (pid, next) = self.core.interrupted(from)?;
			from = next;
			Some(Pid(pid))
		})
	}

	/// Drop everything queued and start the grid afresh, past any error [`Self::advance`] returned.
	/// The program tables have to be led again, and the last version of each SI table set stands.
	pub fn clear(&mut self) {
		self.core.clear();
		self.units.clear();
		self.failed = None;
		self.completions.clear();
	}

	/// The slot [`Self::advance`] lays out next, `None` if none is settled yet. How many are follows
	/// the times a sender declares, not the media it sent, so lay them as the output is read.
	pub fn settled(&self, known: Option<u128>, continuous: bool) -> Option<u128> {
		self.core.settled(known, continuous)
	}

	/// The next slot to lay out, and the first slot a unit still to be pushed could go out in
	/// once every unit that may ride it is known: the `known` that settles it. A running
	/// clock can settle the very next slot before one with queued media comes due.
	pub fn upcoming(&self, continuous: bool) -> Option<(u128, u128)> {
		let index = self.core.following(None, continuous)?;
		Some((index, index.saturating_add(1)))
	}

	/// The earliest slot for tables leading the next unit, including the backfill
	/// from the previous deadline that [`Self::advance`] allows.
	pub fn tables_slot(&self, by: Duration, buffer: Option<&Buffer>) -> u128 {
		self.core.tables_slot(slot(by), buffer.map(Buffer::held))
	}

	/// Current padding bitrate in bits per second, absent for variable-rate output.
	pub fn rate(&self) -> Option<u64> {
		self.core.rate()
	}

	/// The rate the next slot is laid at, and where its packets count from.
	pub fn pace(&self) -> Option<Pace> {
		self.core.phase().map(Pace)
	}

	/// How far its timeline runs ahead of the media's: add it to every media time given here, so
	/// a unit decoding up to [`LEAD`] before the media's zero still has an unsigned time to go
	/// out ahead of.
	pub fn origin(&self) -> Duration {
		self.origin
	}

	/// The PCR on the wire for `ticks` on its timeline ([`Slot::pcr`]): [`Self::origin`] back on
	/// the media's, through the 33-bit wrap below its zero as a DTS there goes.
	pub fn on_wire(&self, ticks: u64) -> u64 {
		engine::on_wire(ticks, self.origin.as_secs())
	}

	/// Skip slots in an empty grid after its sink fell behind.
	pub fn skip_empty(&mut self, index: u128) -> Result<()> {
		self.core.skip_empty(index).map_err(Error::of)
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
	fn lay(&mut self, known: Option<u128>, continuous: bool) -> Result<Option<Slot<T>>> {
		let (mut runs, mut positions, mut raw_units, mut system) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
		let before = self.core.steps();
		let laid = (self.core).lay(
			known,
			continuous,
			&mut runs,
			&mut positions,
			&mut raw_units,
			&mut system,
		);
		work(self.core.steps().saturating_sub(before));
		let Some(laid) = laid.map_err(Error::of)? else {
			return Ok(None);
		};
		let mut out = Slot {
			index: laid.index,
			pace: laid.pace.map(Pace),
			discontinuity: laid.discontinuity,
			pcr: laid.pcr,
			packets: Vec::new(),
			nulls: laid.nulls,
			keyframe: laid.keyframe,
			units: raw_units.into_iter().map(Pid).collect(),
			positions: laid.pace.map(|_| positions),
			clocked: laid.clocked,
			clock: laid.clock.map(Pid),
			tables: laid.tables.and_then(|id| match self.version(id) {
				Some(Version::Psi(psi)) => Some(psi.clone()),
				_ => None,
			}),
			system,
			completions: Vec::new(),
		};
		let count: usize = runs.iter().map(|run| run.count).sum();
		let bytes = count
			.checked_mul(crate::packet::PACKET_SIZE)
			.ok_or(Error::OutOfMemory)?;
		if bytes > 0 {
			out.packets.try_reserve_exact(bytes).map_err(|_| Error::OutOfMemory)?;
		}
		for run in runs {
			self.copy(run, &mut out)?;
		}
		Ok(Some(out))
	}

	/// Copy the packets of `run` into `out`. The core plans only packets it was given, so an error is a bug
	/// in one of the two.
	fn copy(&mut self, run: engine::Run, out: &mut Slot<T>) -> Result<()> {
		const SIZE: usize = crate::packet::PACKET_SIZE;
		if run.copy && run.from == 0 {
			let packets = match self.version(run.version) {
				Some(Version::Psi(psi)) => psi.flagged.as_ref().filter(|_| run.flagged).unwrap_or(&psi.packets),
				Some(Version::Si(packets)) => packets,
				None => return Err(Error::Packets),
			};
			let payload = Payload {
				packets: packets.clone(),
				gone: 0,
				completions: Vec::new(),
			};
			self.units.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
			self.units.insert(run.seq, payload);
		}
		// Where `packets` more end after `from` of them, in bytes.
		let end = |from: usize, packets: usize| from.checked_add(packets)?.checked_mul(SIZE);
		let ticks = self.on_wire(out.pcr);
		let payload = self.units.get_mut(&run.seq).ok_or(Error::Packets)?;
		if out.clocked && out.packets.is_empty() {
			let rest = (run.from.checked_sub(payload.gone))
				.and_then(|from| payload.packets.get(end(from, 0)?..))
				.ok_or(Error::Packets)?;
			let mut moved = Vec::new();
			if !engine::with_pcr(rest, ticks, &mut moved).map_err(|_| Error::OutOfMemory)? {
				return Err(Error::Packets);
			}
			payload.packets = moved.into();
			payload.gone = run.from;
		}
		let (packets, rest) = (run.from.checked_sub(payload.gone))
			.and_then(|from| {
				payload
					.packets
					.get(end(from, 0)?..)?
					.split_at_checked(end(0, run.count)?)
			})
			.ok_or(Error::Packets)?;
		out.packets.extend_from_slice(packets);
		debug_assert!(
			!run.last || rest.is_empty(),
			"the core ends a unit elsewhere than its bytes do"
		);
		if run.last
			&& let Some(payload) = self.units.remove(&run.seq)
			&& !payload.completions.is_empty()
		{
			out.completions.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
			out.completions
				.push(((out.packets.len() / SIZE).saturating_sub(1), payload.completions));
		}
		Ok(())
	}

	/// Whether a multiplex padded to `rate` carries every PES of `demands` by its decode time beside
	/// the clock, which opens as many slots on their packets as it can if `clocked`, and the tables as
	/// last led or set. The program tables count a copy each period of the grid and one led each 500
	/// ms, and SI only its repeats. `false` too where that says too little: before any tables are led,
	/// with SI sent [once](Si::once) a version, or at a rate [`Self::set_rate`] refuses.
	///
	/// The earliest deadline goes first, so a PES is late only if, within some run of full slots,
	/// the packets due outnumber the positions, less those that pass while a PID's buffers drain. A
	/// run ends once all that is released in it has gone out, so only runs up to the shortest that must
	/// have are checked, for a second at most.
	///
	/// Only the longest wait for a PID's buffers counts. PIDs whose large PESs nearly fill windows of
	/// different lengths at the pace theirs drain may wait in turn, so the lowest rate that fits those
	/// can still miss a deadline.
	pub fn fits(&self, rate: u64, demands: &[Demand], clocked: bool) -> bool {
		let asked: Vec<_> = (demands.iter())
			.map(|demand| engine::Asked {
				pid: demand.pid.as_u16(),
				slots: u64::try_from(demand.slots).unwrap_or(u64::MAX),
				cycle: demand.cycle.len(),
			})
			.collect();
		let cycles: Vec<_> = demands.iter().flat_map(Demand::parts).collect();
		self.core.fits(rate, &asked, &cycles, clocked)
	}
}

#[cfg(test)]
mod test;
