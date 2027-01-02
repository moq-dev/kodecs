//! MPEG transport packets, adaptation fields and section assembly.
use crate::clock::{ProgramClock, Span};
use crate::descriptor::Descriptor;
use crate::engine::{Completed, OutOfMemory, Reassembler, SelectOutcome, SelectState};
use crate::error::malformed;
use crate::{Error, Result, health::Continuation, psi, psi::Pmt, work::work};
use std::collections::HashMap;

/// A 188-byte transport packet.
pub type TsPacket = [u8; 188];
/// Size of the only supported packet format.
pub const PACKET_SIZE: usize = 188;

/// The 13-bit packet identifier, including the null PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pid(pub(crate) u16);
impl Pid {
	/// The PAT is always on PID zero.
	pub const PAT: Self = Self(0);
	/// The PID of null packets, which only stuff the multiplex.
	pub const NULL: Self = Self(0x1fff);
	/// The PID a packet's header carries.
	pub fn of(packet: &TsPacket) -> Self {
		Self::field([packet[1], packet[2]])
	}
	/// Read a PID from a field with three reserved high bits.
	pub(crate) fn field(bytes: [u8; 2]) -> Self {
		Self(u16::from_be_bytes(bytes) & 0x1fff)
	}
	/// Reject identifiers outside the wire field.
	pub fn new(value: u16) -> Result<Self> {
		if value <= 0x1fff {
			Ok(Self(value))
		} else {
			Err(Error::Malformed(format!("PID out of range: {value}")))
		}
	}
	/// Return the raw 13-bit identifier.
	pub const fn as_u16(self) -> u16 {
		self.0
	}
}

impl std::fmt::Display for Pid {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		self.0.fmt(f)
	}
}

/// The rotating five-bit version of a PSI table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VersionNumber(u8);
impl VersionNumber {
	/// Validate a five-bit version.
	pub fn from_u8(value: u8) -> Result<Self> {
		if value < 32 {
			Ok(Self(value))
		} else {
			Err(Error::Malformed(format!("version out of range: {value}")))
		}
	}
	/// The version to put on the wire.
	pub const fn as_u8(self) -> u8 {
		self.0
	}
	/// Advance to the next table revision, wrapping after 31.
	pub fn increment(&mut self) {
		self.0 = crate::engine::next_version(self.0);
	}
}

/// Named PMT stream types. Unknown and private values stay intact in [`psi::Es`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u8)]
pub enum StreamType {
	/// MPEG-1 video.
	Mpeg1Video = 1,
	/// MPEG-2 video.
	Mpeg2Video = 2,
	/// MPEG-1 audio.
	Mpeg1Audio = 3,
	/// MPEG-2 audio.
	Mpeg2Audio = 4,
	/// Private sections.
	PrivateSections = 5,
	/// Private PES data.
	PrivateData = 6,
	/// ADTS-framed AAC.
	AdtsAac = 15,
	/// AVC video.
	H264 = 0x1b,
	/// HEVC video.
	H265 = 0x24,
	/// AC-3 audio.
	Ac3 = 0x81,
	/// SCTE-35 when registered as CUEI.
	Scte35 = 0x86,
	/// Enhanced AC-3 audio.
	Eac3 = 0x87,
}
impl StreamType {
	/// Interpret a known PMT code. 0x86 needs the CUEI registration to identify SCTE-35.
	pub fn from_u8(value: u8) -> Option<Self> {
		use StreamType::*;
		[
			Mpeg1Video,
			Mpeg2Video,
			Mpeg1Audio,
			Mpeg2Audio,
			PrivateSections,
			PrivateData,
			AdtsAac,
			H264,
			H265,
			Ac3,
			Scte35,
			Eac3,
		]
		.into_iter()
		.find(|ty| *ty as u8 == value)
	}
}
/// The entry `pat` lists for `program`, or for its only program when none is selected, and
/// whether it is the only one. `None` while an unselected PAT lists no program. An entry whose PMT
/// PID is outside 1 to 8190 is an error.
pub fn select(program: Option<u16>, pat: &psi::Pat) -> Result<Option<(psi::Association, bool)>> {
	let mut state = SelectState::new(program);
	for entry in &pat.programs {
		state.push(entry.program_number, entry.pmt_pid.as_u16());
	}
	let numbers = || {
		pat.programs
			.iter()
			.filter(|entry| entry.program_number != 0)
			.map(|entry| entry.program_number)
			.collect::<Vec<_>>()
	};
	match state.finish() {
		SelectOutcome::None => Ok(None),
		SelectOutcome::Found { program, pid, sole } => Ok(Some((
			psi::Association {
				program_number: program,
				pmt_pid: Pid(pid),
			},
			sole,
		))),
		SelectOutcome::InvalidPid(pid) => Err(malformed!("invalid PMT PID {pid}")),
		SelectOutcome::Missing(program) => Err(Error::MissingProgram {
			program,
			programs: numbers(),
		}),
		SelectOutcome::Multiple => Err(Error::MultiplePrograms { programs: numbers() }),
	}
}

/// What a PMT says of one elementary stream. A route lasts as long as its PID's listing does.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Listing {
	/// Raw PMT stream type.
	pub stream_type: u8,
	/// Elementary stream descriptors in wire order.
	pub descriptors: Vec<Descriptor>,
	/// Carries sections rather than PES: private sections (0x05), the DSM-CC types (0x0A to
	/// 0x0D), and SCTE-35 (0x86) in a program registered as 'CUEI', since 0x86 alone is also DTS.
	pub sections: bool,
}

impl Listing {
	/// Index a PMT by elementary PID, resolving CUEI registration at program scope.
	pub fn table(pmt: &Pmt) -> HashMap<Pid, Self> {
		// SCTE-35 is announced by a program-level registration descriptor with
		// format_identifier 'CUEI' (ITU-T J.181). The stream itself uses
		// stream_type 0x86, which is also a DTS audio variant, so detection keys
		// off the CUEI descriptor, not the stream type alone.
		let cuei = crate::descriptor::registered(&pmt.program_info, b"CUEI");
		pmt.streams
			.iter()
			.map(|es| {
				let listing = Listing {
					stream_type: es.stream_type,
					descriptors: es.descriptors.clone(),
					sections: section_framed(es.stream_type, cuei),
				};
				(es.pid, listing)
			})
			.collect()
	}
}

/// Whether a stream of `stream_type` carries sections rather than PES: private sections (0x05),
/// the ISO 13818-6 DSM-CC types, each of which rides DSM-CC sections (0x0A multiprotocol
/// encapsulation, 0x0B U-N messages and carousels, 0x0C stream descriptors, 0x0D any DSM-CC
/// section), and SCTE-35 (0x86) in a program whose descriptors carry the 'CUEI' registration.
/// 0x86 is also a DTS audio type, so without it the stream is not read as cues.
pub(crate) fn section_framed(stream_type: u8, cuei: bool) -> bool {
	crate::engine::framed(stream_type, cuei)
}

/// Whether a packet's adaptation field sets `discontinuity_indicator`.
///
/// What that declares depends on the PID: a continuity-counter break on an elementary
/// stream, and additionally a system time-base break on the program's PCR PID. It rides an
/// adaptation-only packet (a clock packet with no payload) as readily as a payload one.
pub fn discontinuity_indicator(pkt: &[u8; 188]) -> bool {
	crate::engine::indicator(pkt, 0x80)
}

/// The PCR a packet's adaptation field carries, in 27 MHz ticks, so below the 2^33 * 300
/// wrap. `None` for an extension past 299, which no clock counts to.
pub fn pcr(pkt: &[u8; 188]) -> Option<u64> {
	crate::engine::pcr(pkt)
}
/// Locks onto the 188-byte packet grid of a TS byte stream.
///
/// 0x47 is the packet sync byte but also occurs freely in payload (TS has no byte
/// stuffing), so a lone 0x47 isn't a boundary.
#[derive(Clone, Copy, Default)]
pub struct Framer {
	/// False until a candidate is confirmed by the next packet's sync byte; once true we
	/// stride 188 at a time and trust the per-packet check. Persists across calls so a
	/// candidate pending confirmation at a buffer tail is re-confirmed, not trusted blindly.
	synced: bool,
}

impl Framer {
	/// Where the next whole packet in `buf` at or after `*off` starts, advancing `*off` past
	/// it. `None` once no confirmed packet remains, with `*off` at the first byte the next
	/// call still needs.
	pub fn next(&mut self, buf: &[u8], off: &mut usize) -> Option<usize> {
		let (next, synced, packet) = crate::engine::frame(buf, *off, self.synced);
		work(
			packet
				.unwrap_or(next)
				.saturating_sub(*off)
				.saturating_add(usize::from(packet.is_some())),
		);
		self.synced = synced;
		*off = next;
		packet
	}
}

/// Reads whole PATs off PID 0: reassembles its sections, drops any whose CRC fails, and
/// collects the rest until every section of a version is in. A clone shares what is collected.
#[derive(Clone, Default)]
pub struct PatReader {
	sections: SectionReassembler,
	table: psi::PatAssembler,
}

impl PatReader {
	/// Consume one packet on PID 0 judged `continuation`, counting each section dropped for a bad
	/// CRC into `crc_error`. Returns whether the whole PAT this packet completed, if any, changed.
	pub fn push(
		&mut self,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		crc_error: &mut u64,
	) -> Result<Option<psi::PatUpdate>> {
		// Building the PAT can still fail after reassembly consumed a partial section.
		if matches!(continuation, Continuation::Broken | Continuation::Corrupt) {
			self.restart();
		}
		let mut next = self.try_clone()?;
		let mut errors = *crc_error;
		let update = next.read(pkt, continuation, &mut errors)?;
		*self = next;
		*crc_error = errors;
		Ok(update)
	}

	pub(crate) fn try_clone(&self) -> Result<Self> {
		Ok(Self {
			sections: self.sections.try_clone()?,
			table: self.table.clone(),
		})
	}

	/// Read into speculative state, or a demux that fails permanently on OOM.
	pub(crate) fn read(
		&mut self,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		crc_error: &mut u64,
	) -> Result<Option<psi::PatUpdate>, OutOfMemory> {
		let sections = self.sections.tables(pkt, continuation, psi::PAT_TABLE_ID, crc_error)?;
		self.table
			.push_verified((0..sections.len()).map(|index| sections.data(index)))
	}

	/// Forget the table collected, so it reads as a change once every section comes round again.
	pub fn forget(&mut self) {
		self.table = psi::PatAssembler::default();
	}

	/// Drop a section still partial, keeping the table collected.
	pub(crate) fn restart(&mut self) {
		self.sections.reset();
	}

	/// Borrow the partial PAT bytes, started flag, and collected table for zero-copy lookahead.
	pub(crate) fn state(&self) -> (&[u8], bool, Option<&crate::engine::PatTable>) {
		(
			self.sections.core.bytes(),
			self.sections.core.started(),
			self.table.table(),
		)
	}
}

/// Reads the PMTs off one PID, of every program on it, dropping any section whose CRC fails.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct PmtReader(SectionReassembler);

#[cfg(test)]
impl PmtReader {
	pub(crate) fn from_state(bytes: &[u8], started: bool) -> Result<Self> {
		let core = Reassembler::from_parts(bytes, None, started)?;
		Ok(Self(SectionReassembler { core, span: None }))
	}

	pub(crate) fn try_clone(&self) -> Result<Self> {
		Ok(Self(self.0.try_clone()?))
	}

	/// Consume one packet on the PID judged `continuation`, counting each section dropped for a bad
	/// CRC into `crc_error`. Returns the PMTs it completed.
	pub fn read(
		&mut self,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		crc_error: &mut u64,
	) -> Result<Vec<Pmt>, OutOfMemory> {
		// Fast path: when no partial section is held before this packet, mutate in place and
		// restore the empty state on OOM without allocating a clone of the section reader.
		if self.0.held() == 0 {
			let was_started = self.0.core.started();
			let mut errors = *crc_error;
			let sections = self.0.tables(pkt, continuation, psi::PMT_TABLE_ID, &mut errors)?;
			let count = sections.len();
			if count == 0 {
				*crc_error = errors;
				return Ok(Vec::new());
			}
			let mut out = Vec::new();
			if out.try_reserve_exact(count).is_err() {
				self.0.restore_empty(was_started);
				return Err(crate::engine::oom());
			}
			for index in 0..count {
				match Pmt::try_parse_checked(sections.data(index), false) {
					Ok(Some(pmt)) => out.push(pmt),
					Ok(None) => {}
					Err(error) => {
						self.0.restore_empty(was_started);
						return Err(error);
					}
				}
			}
			*crc_error = errors;
			return Ok(out);
		}
		// Split PMT in progress: clone the partial bytes so an OOM during PMT conversion rolls back.
		let mut next = self.try_clone().map_err(|_| crate::engine::oom())?;
		let mut errors = *crc_error;
		let sections = next.0.tables(pkt, continuation, psi::PMT_TABLE_ID, &mut errors)?;
		let count = sections.len();
		let mut out = Vec::new();
		if count > 0 {
			out.try_reserve_exact(count).map_err(|_| crate::engine::oom())?;
			for index in 0..count {
				if let Some(pmt) = Pmt::try_parse_checked(sections.data(index), false)? {
					out.push(pmt);
				}
			}
		}
		*self = next;
		*crc_error = errors;
		Ok(out)
	}
}

/// Whether every adaptation field fits inside the length its packet declares, and a PCR
/// it carries is one.
pub fn adaptation_valid(pkt: &[u8; crate::packet::PACKET_SIZE]) -> bool {
	crate::engine::adaptation_valid(pkt)
}

/// Where a packet's payload is.
pub enum Payload<'a> {
	/// Adaptation field only, or reserved `adaptation_field_control`.
	None,
	/// The payload following any adaptation field.
	Bytes(&'a [u8]),
	/// The adaptation field claims to run past the packet.
	Malformed,
}

/// Locate the payload and distinguish absent data from a malformed adaptation field.
pub fn payload(pkt: &[u8; crate::packet::PACKET_SIZE]) -> Payload<'_> {
	match crate::engine::payload(pkt) {
		Ok(Some(at)) => pkt.get(at..).map_or(Payload::Malformed, Payload::Bytes),
		Ok(None) => Payload::None,
		Err(()) => Payload::Malformed,
	}
}

/// Byte-level reassembler for MPEG-TS private sections on one PID.
///
/// Private sections (SCTE-35 table_id 0xFC and others) are not PES. This handles
/// pointer_field alignment and sections split across packets (including a 3-byte
/// header split, where section_length is not yet known). It keeps no continuity counter of its
/// own, so every packet on the PID has to reach it with the verdict of the
/// [`Multiplex`](crate::health::Multiplex) or [`Demux`](crate::demux::Demux) that reads the input.
/// Deliberately minimal: just enough to recover whole sections verbatim.
pub struct SectionReassembler {
	core: Reassembler,
	/// Placement of the partial section's first byte, bracketed even while it assembles.
	pub span: Option<Span>,
}

impl Default for SectionReassembler {
	fn default() -> Self {
		Self {
			core: Reassembler::new(),
			span: None,
		}
	}
}

impl Clone for SectionReassembler {
	fn clone(&self) -> Self {
		match self.core.try_clone() {
			Ok(core) => Self { core, span: self.span },
			Err(_) => {
				let layout = std::alloc::Layout::array::<u8>(self.core.held().max(1))
					.unwrap_or_else(|_| std::alloc::Layout::new::<u8>());
				std::alloc::handle_alloc_error(layout);
			}
		}
	}
}

impl SectionReassembler {
	/// Consume one 188-byte TS packet judged `continuation`, appending every completed section
	/// to `out`.
	pub fn push(&mut self, pkt: &[u8; 188], continuation: Continuation, out: &mut Vec<Vec<u8>>) -> Result<()> {
		// Discard any partial section before a continuity gap or corrupt packet so a subsequent
		// allocation failure cannot leave stale bytes that a retry could bridge across the gap.
		if matches!(continuation, Continuation::Broken | Continuation::Corrupt) {
			self.reset();
		}
		if self.held() == 0 {
			let was_started = self.core.started();
			let mut completed = self.read(pkt, continuation, 0, None)?;
			if out.try_reserve(completed.len()).is_err() {
				self.restore_empty(was_started);
				return Err(Error::OutOfMemory);
			}
			for index in 0..completed.len() {
				out.push(completed.take_data(index));
			}
			return Ok(());
		}
		let mut next = self.try_clone()?;
		let mut completed = next.read(pkt, continuation, 0, None)?;
		out.try_reserve(completed.len()).map_err(|_| Error::OutOfMemory)?;
		*self = next;
		for index in 0..completed.len() {
			out.push(completed.take_data(index));
		}
		Ok(())
	}

	pub(crate) fn reset(&mut self) {
		self.core.reset();
		self.span = None;
	}

	pub(crate) fn started(&self) -> bool {
		self.core.started()
	}

	pub(crate) fn restore_empty(&mut self, started: bool) {
		self.core = Reassembler::from_parts(&[], None, started).unwrap_or_else(|_| Reassembler::new());
		self.span = None;
	}

	pub(crate) fn try_clone(&self) -> Result<Self> {
		Ok(Self {
			core: self.core.try_clone()?,
			span: self.span,
		})
	}

	/// The sections of `table_id` one packet completed, counting those whose CRC fails into
	/// `crc_error` instead. Other tables may share the PID.
	fn tables(
		&mut self,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		table_id: u8,
		crc_error: &mut u64,
	) -> Result<Completed, OutOfMemory> {
		self.core.set_place(self.span.map(Span::core));
		let (completed, corrupt) = self.core.read_table(pkt, continuation.chain(), table_id)?;
		self.span = self.core.place().map(Span::from);
		*crc_error = crc_error.saturating_add(corrupt);
		work(completed.total_bytes());
		Ok(completed)
	}

	/// The sections that the packet at input offset `at` completed, placed on `clock`. When memory
	/// runs out, the packet counts as not read.
	pub(crate) fn read(
		&mut self,
		pkt: &[u8; 188],
		continuation: Continuation,
		at: u64,
		clock: Option<&ProgramClock>,
	) -> Result<Completed, OutOfMemory> {
		self.core.set_place(self.span.map(Span::core));
		let out = self
			.core
			.read(pkt, continuation.chain(), at, clock.map(ProgramClock::core))?;
		self.span = self.core.place().map(Span::from);
		work(out.total_bytes());
		Ok(out)
	}

	/// How many bytes of a partial section it holds.
	pub(crate) fn held(&self) -> usize {
		self.core.held()
	}
}
/// Whether a packet's adaptation field sets `random_access_indicator`.
pub fn random_access_indicator(pkt: &[u8; crate::packet::PACKET_SIZE]) -> bool {
	crate::engine::indicator(pkt, 0x40)
}
impl Framer {
	/// Probe for a sustained sync grid, discarding leading junk. Call until true before
	/// framing a byte-exact stream. At EOF two syncs suffice. Reject M2TS and RS parity.
	pub fn probe(scratch: &mut Vec<u8>, eof: bool) -> Result<bool> {
		let (size, junk, tried) = crate::engine::probe(scratch, eof);
		work(tried);
		if let Some(size) = size
			&& size != PACKET_SIZE
		{
			return Err(Error::PacketSize(size));
		}
		scratch.drain(..junk);
		Ok(size.is_some())
	}
}

#[cfg(test)]
mod test;
