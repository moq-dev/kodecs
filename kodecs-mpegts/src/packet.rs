//! MPEG transport packets, adaptation fields and section assembly.
use crate::clock::{ProgramClock, Span};
use crate::descriptor::Descriptor;
use crate::{Error, Result, error::ensure, health::Continuation, psi, psi::Pmt, work::work};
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
	// program_number 0 is the network PID association, not a program.
	let programs: Vec<_> = pat.programs.iter().filter(|entry| entry.program_number != 0).collect();
	let numbers = || programs.iter().map(|entry| entry.program_number).collect::<Vec<_>>();
	let entry = match program {
		Some(program) => match programs.iter().find(|entry| entry.program_number == program) {
			Some(entry) => entry,
			None => {
				return Err(Error::MissingProgram {
					program,
					programs: numbers(),
				});
			}
		},
		None => match programs.as_slice() {
			[] => return Ok(None),
			[entry] => entry,
			_ => return Err(Error::MultiplePrograms { programs: numbers() }),
		},
	};
	// PIDs 0 and 8191 are the PAT and null packets (ISO/IEC 13818-1 table 2-3).
	let pid = entry.pmt_pid;
	ensure!(pid != Pid::PAT && pid != Pid::NULL, "invalid PMT PID {pid}");
	Ok(Some((**entry, programs.len() == 1)))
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
	) -> Option<psi::PatUpdate> {
		let sections = self.sections.tables(pkt, continuation, psi::PAT_TABLE_ID, crc_error);
		self.table.push(sections.iter().map(Vec::as_slice))
	}

	/// Forget the table collected, so it reads as a change once every section comes round again.
	pub fn forget(&mut self) {
		self.table = psi::PatAssembler::default();
	}

	/// Drop a section still partial, keeping the table collected.
	pub(crate) fn restart(&mut self) {
		self.sections = SectionReassembler::default();
	}
}

/// Reads the PMTs off one PID, of every program on it, dropping any section whose CRC fails.
#[derive(Clone, Default)]
pub(crate) struct PmtReader(SectionReassembler);

impl PmtReader {
	/// Consume one packet on the PID judged `continuation`, counting each section dropped for a bad
	/// CRC into `crc_error`. Returns the PMTs it completed.
	pub fn push(
		&mut self,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		crc_error: &mut u64,
	) -> Vec<Pmt> {
		(self.0.tables(pkt, continuation, psi::PMT_TABLE_ID, crc_error).iter())
			.filter_map(|section| Pmt::parse(section))
			.collect()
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
#[derive(Clone, Default)]
pub struct SectionReassembler {
	/// Bytes of the section currently being reassembled. Its 3-byte header (and
	/// thus section_length) may not all be present yet, so completeness is
	/// re-checked as bytes arrive; empty means no section in progress.
	pub(crate) acc: Vec<u8>,
	/// Placement of the partial section's first byte, bracketed even while it assembles.
	pub span: Option<Span>,
	/// Whether any packet has reached it, so a duplicate repeats one it read.
	started: bool,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "payload is nonempty, pointer and section lengths are checked before slicing, and the cursor follows the buffered bytes"
)]
impl SectionReassembler {
	/// Consume one 188-byte TS packet judged `continuation`, appending every completed section
	/// to `out`.
	pub fn push(&mut self, pkt: &[u8; 188], continuation: Continuation, out: &mut Vec<Vec<u8>>) {
		let mut completed = Vec::new();
		self.push_at(pkt, continuation, None, &mut completed);
		out.extend(completed.into_iter().map(|(_, section)| section));
	}

	/// The sections of `table_id` one packet completed, counting those whose CRC fails into
	/// `crc_error` instead. Other tables may share the PID.
	fn tables(
		&mut self,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		table_id: u8,
		crc_error: &mut u64,
	) -> Vec<Vec<u8>> {
		let mut sections = Vec::new();
		self.push(pkt, continuation, &mut sections);
		sections.retain(|section| {
			let ours = section.first() == Some(&table_id);
			let good = ours && psi::crc_ok(section);
			*crc_error = crc_error.saturating_add(u64::from(ours && !good));
			good
		});
		sections
	}

	pub(crate) fn push_at(
		&mut self,
		pkt: &[u8; 188],
		continuation: Continuation,
		source: Option<(u64, Option<&ProgramClock>)>,
		out: &mut Vec<(Option<Span>, Vec<u8>)>,
	) {
		use crate::engine::Take;
		let (lost, take) = crate::engine::section(pkt, continuation.chain(), !self.started);
		// The first packet since a reader began following the PID may repeat one it never got.
		self.started |= continuation != Continuation::Corrupt;
		if lost {
			self.acc.clear();
		}
		let end = source.map_or(crate::packet::PACKET_SIZE as u64, |(at, _)| {
			at.saturating_add(crate::packet::PACKET_SIZE as u64)
		});
		let clock = source.and_then(|(_, clock)| clock);
		match take {
			Take::Nothing => {}
			Take::Start(tail, start) => {
				if !self.acc.is_empty() {
					// Complete the section in progress with its tail. With nothing in
					// progress (stream just joined, or a reset dropped the partial) these
					// bytes are an orphaned fragment, so skip straight to the pointer_field.
					self.acc.extend_from_slice(&pkt[tail..start]);
					self.drain(out, clock, end - (pkt.len() - start) as u64);
				}
				// The pointer_field is a hard section boundary: drop any leftover partial
				// and start the section it points to.
				self.acc.clear();
				self.acc.extend_from_slice(&pkt[start..]);
				self.span = self.place(clock, end);
				self.drain(out, clock, end);
			}
			// A packet that starts no section and follows on none is unaligned, so it is ignored until
			// the next start, rather than resuming on stray bytes that merely look like a section.
			Take::Join(_) if self.acc.is_empty() => {}
			Take::Join(at) => {
				self.acc.extend_from_slice(&pkt[at..]);
				self.drain(out, clock, end);
			}
		}
	}

	/// Move every complete section out of `acc` into `out`, stopping at the first
	/// partial. The 3-byte header (which holds section_length) can itself be split
	/// across TS packets, so a short buffer waits for more bytes rather than being
	/// dropped. Every complete section is carried verbatim (SCTE-35 and any other
	/// private-section table on the PID); only 0xff stuffing is dropped.
	fn drain(&mut self, out: &mut Vec<(Option<Span>, Vec<u8>)>, clock: Option<&ProgramClock>, end: u64) {
		loop {
			let full = match crate::engine::assembled(&self.acc) {
				None => {
					self.acc.clear();
					return;
				}
				Some(0) => return,
				Some(n) => n,
			};
			work(self.acc.len());
			out.push((self.span.take(), self.acc.drain(..full).collect()));
			self.span = self.place(clock, end);
		}
	}

	/// Where the section opening `acc`, which ends at input offset `end`, starts. All of it came in
	/// the packet `end` is in, so it starts no earlier than the input whatever offset that packet has.
	fn place(&self, clock: Option<&ProgramClock>, end: u64) -> Option<Span> {
		clock?.span(end.checked_sub(self.acc.len() as u64)?)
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
