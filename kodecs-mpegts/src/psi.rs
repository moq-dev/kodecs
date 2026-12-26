//! PAT, PMT, and PES header parsing for the importer's demux.
//!
//! Sections arrive whole from the importer's reassembler, so a table spanning packets or
//! sitting behind a nonzero pointer_field parses like any other. A PAT or PMT section is
//! used only when its CRC-32/MPEG-2 matches: a corrupt one is dropped whole, and the last
//! good table stays in force until a repetition replaces it.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use crate::Pid;

use super::error::{Context, Result, ensure, ensure_supported, unsupported};
use crate::descriptor::Descriptor;
use crate::work::work;

/// CRC-32/MPEG-2 (ISO/IEC 13818-1 Annex A), MSB first with no final XOR.
#[expect(clippy::indexing_slicing, reason = "both table indices are in 0..256")]
pub(crate) fn checksum(bytes: &[u8]) -> u32 {
	// A static keeps unoptimized builds from copying the table for each lookup.
	static TABLE: [u32; 256] = {
		let mut table = [0; 256];
		let mut i = 0;
		while i < table.len() {
			let mut crc = (i as u32) << 24;
			let mut bit = 0;
			while bit < 8 {
				crc = (crc << 1) ^ if crc >> 31 != 0 { 0x04c1_1db7 } else { 0 };
				bit += 1;
			}
			table[i] = crc;
			i += 1;
		}
		table
	};
	bytes.iter().fold(u32::MAX, |crc, &byte| {
		let index = (crc >> 24) as u8 ^ byte;
		(crc << 8) ^ TABLE[usize::from(index)]
	})
}

/// Whether a section's trailing CRC-32/MPEG-2 matches the bytes before it.
pub fn crc_ok(section: &[u8]) -> bool {
	section.len() >= 4 && checksum(section) == 0
}

/// Encode the exporter's single-program PAT independently of TS packet boundaries.
pub fn encode_pat(pat: &Pat, version: crate::packet::VersionNumber) -> Result<bytes::Bytes> {
	let mut section = vec![PAT_TABLE_ID, 0xb0, 0];
	section.extend_from_slice(&pat.transport_stream_id.to_be_bytes());
	section.extend_from_slice(&[0xc1 | (version.as_u8() << 1), 0, 0]);
	for entry in &pat.programs {
		section.extend_from_slice(&entry.program_number.to_be_bytes());
		section.extend_from_slice(&(0xe000 | entry.pmt_pid.as_u16()).to_be_bytes());
	}
	finish_section(section)
}

/// Encode a PMT at `version`, rejecting descriptor or table lengths that MPEG-TS cannot represent.
pub fn encode_pmt(pmt: &Pmt, version: crate::packet::VersionNumber) -> Result<bytes::Bytes> {
	let mut section = vec![PMT_TABLE_ID, 0xb0, 0];
	section.extend_from_slice(&pmt.program_number.to_be_bytes());
	section.extend_from_slice(&[0xc1 | (version.as_u8() << 1), 0, 0]);
	section.extend_from_slice(&(0xe000 | pmt.pcr_pid.unwrap_or(Pid::NULL).as_u16()).to_be_bytes());
	encode_descriptors(&mut section, &pmt.program_info)?;
	for stream in &pmt.streams {
		section.push(stream.stream_type);
		section.extend_from_slice(&(0xe000 | stream.pid.as_u16()).to_be_bytes());
		encode_descriptors(&mut section, &stream.descriptors)?;
	}
	finish_section(section)
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "each descriptor has a two-byte prefix and a slice length no greater than isize::MAX"
)]
fn encode_descriptors(out: &mut Vec<u8>, descriptors: &[Descriptor]) -> Result<()> {
	let length = descriptors
		.iter()
		.try_fold(0usize, |sum, d| sum.checked_add(2 + d.data.len()))
		.ok_or_else(|| unsupported!("descriptor length overflow"))?;
	ensure_supported!(length <= 0x0fff, "PSI descriptor loop exceeds 4095 bytes");
	out.extend_from_slice(&(0xf000 | length as u16).to_be_bytes());
	for descriptor in descriptors {
		let length =
			u8::try_from(descriptor.data.len()).map_err(|_| unsupported!("PSI descriptor exceeds 255 bytes"))?;
		out.extend_from_slice(&[descriptor.tag, length]);
		out.extend_from_slice(&descriptor.data);
	}
	Ok(())
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "the encoder always starts with a three-byte section header"
)]
fn finish_section(mut section: Vec<u8>) -> Result<bytes::Bytes> {
	let length = section.len() - 3 + 4;
	ensure_supported!(
		length <= SECTION_LENGTH_MAX,
		"PAT/PMT section exceeds {SECTION_LENGTH_MAX} bytes"
	);
	section[1] |= (length >> 8) as u8;
	section[2] = length as u8;
	let crc = checksum(&section);
	section.extend_from_slice(&crc.to_be_bytes());
	Ok(section.into())
}

/// The bytes before those section_length counts.
const SECTION_HEADER: usize = 3;
/// The longest section_length of a PAT or PMT section (ISO/IEC 13818-1 2.4.4.4 and 2.4.4.9).
const SECTION_LENGTH_MAX: usize = 1021;

/// The table_id of a PAT section.
pub const PAT_TABLE_ID: u8 = 0x00;
/// The table_id of a PMT section.
pub const PMT_TABLE_ID: u8 = 0x02;

/// The long-form section header a PAT or PMT carries (ISO/IEC 13818-1 2.4.4.4).
struct Header<'a> {
	/// transport_stream_id on a PAT, program_number on a PMT.
	extension: u16,
	version: u8,
	/// Clear on a table announced ahead of use, which is not in force yet.
	current: bool,
	number: u8,
	last: u8,
	/// Everything between the header and the CRC.
	body: &'a [u8],
}

impl<'a> Header<'a> {
	/// A whole section as the reassembler delivers it: exactly `3 + section_length` bytes.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "a long section must contain the eight-byte header and four-byte CRC before field access"
	)]
	fn parse(section: &'a [u8]) -> Option<Self> {
		// section_syntax_indicator: PAT and PMT always use the long form.
		if section.len() < 12 || !crate::si::is_complete_section(section) || !crc_ok(section) || section[1] & 0x80 == 0
		{
			return None;
		}
		Some(Self {
			extension: u16::from_be_bytes([section[3], section[4]]),
			version: (section[5] >> 1) & 0x1f,
			current: section[5] & 0x01 != 0,
			number: section[6],
			last: section[7],
			body: &section[8..section.len() - 4],
		})
	}
}

/// A 13-bit PID behind three reserved bits.
fn pid(bytes: [u8; 2]) -> Pid {
	Pid::field(bytes)
}

/// A 12-bit length behind four reserved or unused bits.
fn length(bytes: [u8; 2]) -> usize {
	usize::from(u16::from_be_bytes(bytes) & 0x0fff)
}

/// One program the PAT lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Association {
	/// 0 names the network PID rather than a program.
	pub program_number: u16,
	/// PID carrying the corresponding PMT.
	pub pmt_pid: Pid,
}

/// A whole program association table, every section of its version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pat {
	/// Transport stream identifier.
	pub transport_stream_id: u16,
	/// Associations in PAT order.
	pub programs: Vec<Association>,
}

/// What the PAT sections one packet completed say of the table they belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PatUpdate {
	/// Every section is in, and at least one arrived since the last update.
	Changed(Pat),
	/// Sections of the table already reported came round again, unchanged.
	Repeated,
}

/// The sections of one PAT version collected so far.
#[derive(Clone)]
struct Sections {
	version: u8,
	transport_stream_id: u16,
	last: u8,
	/// By section_number, each shared with every clone.
	entries: BTreeMap<u8, Arc<[Association]>>,
}

impl Sections {
	fn complete(&self) -> bool {
		self.entries.len() > usize::from(self.last)
	}

	fn table(&self) -> Pat {
		work(self.entries.values().map(|entries| entries.len()).sum());
		Pat {
			transport_stream_id: self.transport_stream_id,
			programs: self
				.entries
				.values()
				.flat_map(|entries| entries.iter().copied())
				.collect(),
		}
	}
}

/// Collects PAT sections until every section of one version has arrived.
///
/// A PAT that needs more than one section is complete only once all of them are in, so a
/// program is never missed for having been listed in a section still on its way.
///
/// Clones share the sections collected, so one is cheap however large the table is.
#[derive(Clone, Default)]
pub(crate) struct PatAssembler {
	sections: Option<Arc<Sections>>,
}

impl PatAssembler {
	/// Fold in the CRC-protected PAT sections one packet completed, reporting the last whole
	/// table among them. `None` while sections are missing.
	///
	/// The table is built at most once, and only when it changed. A revision arrives under
	/// another version, so a section that differs from the one held under its number starts the
	/// table over: each table built has had every section sent for it.
	pub fn push<'a>(&mut self, sections: impl IntoIterator<Item = &'a [u8]>) -> Option<PatUpdate> {
		let mut whole = None;
		let mut changed = false;
		for section in sections {
			let Some(new) = self.section(section) else {
				continue;
			};
			if let Some(sections) = self.sections.as_ref().filter(|sections| sections.complete()) {
				changed |= new;
				whole = Some(sections.clone());
			}
		}
		let whole = whole?;
		Some(match changed {
			true => PatUpdate::Changed(whole.table()),
			false => PatUpdate::Repeated,
		})
	}

	/// Collect one section, returning whether it was new, or `None` for one the table in force
	/// has no use for.
	#[expect(clippy::indexing_slicing, reason = "Header::parse requires a whole section")]
	fn section(&mut self, section: &[u8]) -> Option<bool> {
		if section.len() > SECTION_HEADER + SECTION_LENGTH_MAX {
			return None;
		}
		let header = Header::parse(section)?;
		if section[0] != PAT_TABLE_ID || !header.current || header.number > header.last {
			return None;
		}
		let (entries, []) = header.body.as_chunks::<4>() else {
			return None;
		};
		work(entries.len());
		let entries = entries.iter().map(|entry| Association {
			program_number: u16::from_be_bytes([entry[0], entry[1]]),
			pmt_pid: pid([entry[2], entry[3]]),
		});

		if let Some(sections) = self.sections.as_mut().filter(|sections| {
			(sections.version, sections.transport_stream_id, sections.last)
				== (header.version, header.extension, header.last)
		}) {
			match sections.entries.get(&header.number) {
				Some(held) if held.iter().copied().eq(entries.clone()) => return Some(false),
				Some(_) => {}
				None => {
					// Another clone still holding these sections costs a copy of at most 256 pointers.
					Arc::make_mut(sections).entries.insert(header.number, entries.collect());
					return Some(true);
				}
			}
		}
		self.sections = Some(Arc::new(Sections {
			version: header.version,
			transport_stream_id: header.extension,
			last: header.last,
			entries: BTreeMap::from([(header.number, entries.collect())]),
		}));
		Some(true)
	}
}

/// One elementary stream a PMT lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Es {
	/// The raw stream_type, kept whole so a type this crate has no name for still routes.
	pub stream_type: u8,
	/// Elementary PID.
	pub pid: Pid,
	/// Descriptors attached to this elementary stream.
	pub descriptors: Vec<Descriptor>,
}

/// The longest a receiver holds data of a stream before decoding it (H.222.0 (08/2023) 2.4.2.7),
/// unless its type or descriptors allow longer ([`Es::hold`]).
pub(crate) const HOLD: Duration = Duration::from_secs(1);

impl Es {
	/// The longest a receiver may hold the stream's data before decoding it, by its type and
	/// descriptors: H.222.0 (08/2023) 2.4.2.7 allows [`HOLD`] in general, 10 s for ISO/IEC 14496,
	/// HEVC, VVC, EVC and LCEVC, and 60 s for still pictures.
	pub(crate) fn hold(&self) -> Duration {
		let coded = Duration::from_secs(10);
		// Whether a descriptor of `tag` sets the bit `mask` of the byte that `at` finds in it.
		let flagged = |tag: u8, at: fn(&[u8]) -> usize, mask: u8| {
			(self.descriptors.iter())
				.filter(|descriptor| descriptor.tag == tag)
				.any(|descriptor| {
					descriptor
						.data
						.get(at(&descriptor.data))
						.is_some_and(|byte| byte & mask != 0)
				})
		};
		// The stream types are Table 2-34's. Each codec's descriptor says whether it has stills.
		let (hold, still) = match self.stream_type {
			// MPEG-1 and MPEG-2 video "may contain either moving or still picture data" even where
			// still_picture_flag is 0 (2.6.3), so nothing declares that it has none.
			0x01 | 0x02 | 0x22 => (HOLD, true),
			// AVC and its extensions: AVC_still_present (2.6.64).
			0x1b | 0x1f | 0x20 | 0x23 | 0x26 => (coded, flagged(40, |_| 3, 0x80)),
			// HEVC and its extensions: HEVC_still_present_flag (2.6.95).
			0x24 | 0x25 | 0x28..=0x2b | 0x31 => (coded, flagged(56, |_| 12, 0x40)),
			// VVC: VVC_still_present_flag, past a list of 4-byte sub-profiles (2.6.129).
			0x33 | 0x34 => {
				let at = |data: &[u8]| {
					usize::from(data.get(1).copied().unwrap_or_default())
						.saturating_mul(4)
						.saturating_add(4)
				};
				(coded, flagged(57, at, 0x40))
			}
			// EVC: EVC_still_present_flag (2.6.133).
			0x35 => (coded, flagged(58, |_| 10, 0x02)),
			// The other parts of ISO/IEC 14496, and LCEVC.
			0x10..=0x13 | 0x1c | 0x1d | 0x36 => (coded, false),
			// JPEG 2000: still_mode (2.6.80).
			0x21 => (HOLD, flagged(50, |_| 23, 0x80)),
			// JPEG XS: still_mode, in an extension descriptor (2.6.127).
			0x32 => {
				let xs = |data: &[u8]| if data.first() == Some(&0x14) { 29 } else { usize::MAX };
				(HOLD, flagged(63, xs, 0x80))
			}
			_ => (HOLD, false),
		};
		if still { Duration::from_secs(60) } else { hold }
	}
}

/// A program map table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pmt {
	/// The program this PMT describes.
	pub program_number: u16,
	/// `None` when the PMT names PID 0x1FFF: the program carries no clock of its own.
	pub pcr_pid: Option<Pid>,
	/// Descriptors applying to the entire program.
	pub program_info: Vec<Descriptor>,
	/// Elementary streams in PMT order.
	pub streams: Vec<Es>,
}

impl Pmt {
	/// An explicit program filters tables sharing a PID. A single-program import follows the PAT's PID.
	pub fn matches(&self, program: Option<u16>) -> bool {
		program.is_none_or(|number| number == self.program_number)
	}

	/// Parse one CRC-protected PMT section. `None` for a table not yet in force, one that
	/// claims more than one section (a PMT never does), or one whose lengths overrun it.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "program and stream headers are checked before reading, loops are length-checked and indices refer to inserted streams"
	)]
	pub fn parse(section: &[u8]) -> Option<Self> {
		let header = Header::parse(section)?;
		if section[0] != PMT_TABLE_ID || !header.current || header.number != 0 || header.last != 0 {
			return None;
		}
		let body = header.body;
		if body.len() < 4 {
			return None;
		}
		let pcr_pid = Some(pid([body[0], body[1]])).filter(|&pid| pid != Pid::NULL);
		let info_len = length([body[2], body[3]]);
		let program_info = descriptors(body.get(4..4 + info_len)?)?;

		let mut rest = &body[4 + info_len..];
		let mut streams = Vec::new();
		// A PID the loop lists again takes the later entry, in the earlier one's place.
		let mut index = HashMap::new();
		while !rest.is_empty() {
			work(1);
			if rest.len() < 5 {
				return None;
			}
			let len = length([rest[3], rest[4]]);
			let es = Es {
				stream_type: rest[0],
				pid: pid([rest[1], rest[2]]),
				descriptors: descriptors(rest.get(5..5 + len)?)?,
			};
			match index.entry(es.pid) {
				Entry::Occupied(entry) => streams[*entry.get()] = es,
				Entry::Vacant(entry) => {
					entry.insert(streams.len());
					streams.push(es);
				}
			}
			rest = &rest[5 + len..];
		}
		Some(Self {
			program_number: header.extension,
			pcr_pid,
			program_info,
			streams,
		})
	}
}

/// A descriptor loop, or `None` if a descriptor runs past it.
#[expect(
	clippy::indexing_slicing,
	reason = "descriptor headers require two bytes and their lengths are checked before advancing"
)]
fn descriptors(mut data: &[u8]) -> Option<Vec<Descriptor>> {
	let mut out = Vec::new();
	while !data.is_empty() {
		work(1);
		let [tag, len, ..] = *data else {
			return None;
		};
		let body = data.get(2..2 + usize::from(len))?;
		out.push(Descriptor {
			tag,
			data: bytes::Bytes::copy_from_slice(body),
		});
		data = &data[2 + usize::from(len)..];
	}
	Some(out)
}

/// A complete PES header and the payload bytes that follow it.
#[non_exhaustive]
pub struct PesStart<'a> {
	/// The packet's header, from its start code through the optional fields and stuffing.
	pub header: &'a [u8],
	/// Stream identifier following the PES start code.
	pub stream_id: u8,
	/// Raw 90 kHz.
	pub pts: Option<u64>,
	/// Raw 90 kHz.
	pub dts: Option<u64>,
	/// The payload length a bounded PES declares, or `None` for an unbounded one (the
	/// usual case for video).
	pub data_len: Option<usize>,
	/// Available bytes after the header, possibly including stuffing.
	pub data: &'a [u8],
}

#[expect(
	clippy::indexing_slicing,
	reason = "the start code, fixed fields and declared optional header are checked in increasing length order"
)]
impl<'a> PesStart<'a> {
	/// The next header boundary needed before parsing, capped by the 8-bit optional length.
	pub fn header_len(payload: &[u8]) -> Result<usize> {
		let prefix = payload.len().min(3);
		ensure!(
			payload[..prefix] == [0, 0, 1][..prefix],
			"missing PES start code prefix"
		);
		if payload.len() < 6 {
			return Ok(6);
		}
		if !has_optional_header(payload[3]) {
			return Ok(6);
		}
		if payload.len() < 9 {
			return Ok(9);
		}
		ensure!(payload[6] & 0xc0 == 0x80, "unexpected PES header marker bits");
		ensure!(payload[7] & 0xc0 != 0x40, "PES DTS without a PTS");
		let len = usize::from(payload[8]);
		let packet_len = usize::from(u16::from_be_bytes([payload[4], payload[5]]));
		ensure!(
			packet_len == 0 || packet_len >= 3 + len,
			"PES packet length shorter than its header"
		);
		Ok(9 + len)
	}

	/// Parse a complete clear PES header and its following payload.
	///
	/// Optional fields this demux has no use for (ESCR, ES rate, trick mode, copy info, the
	/// PES CRC, extensions, stuffing) are skipped by `PES_header_data_length`. Incomplete headers
	/// must be assembled before parsing; malformed headers are refused. A scrambled one parses,
	/// for its stream to refuse: [`Self::scrambled`].
	pub fn parse(payload: &'a [u8]) -> Result<Self> {
		let header_len = Self::header_len(payload)?;
		ensure!(payload.len() >= header_len, "PES header truncated");
		let stream_id = payload[3];
		let packet_len = usize::from(u16::from_be_bytes([payload[4], payload[5]]));

		// Streams that carry no optional header (ISO/IEC 13818-1 table 2-21).
		if header_len == 6 {
			return Ok(Self {
				header: &payload[..6],
				stream_id,
				pts: None,
				dts: None,
				data_len: Some(packet_len),
				data: &payload[6..],
			});
		}

		let (pts_flag, dts_flag) = (payload[7] & 0x80 != 0, payload[7] & 0x40 != 0);
		let header_len = usize::from(payload[8]);
		let optional = payload.get(9..9 + header_len).context("PES header truncated")?;
		let data_len = match packet_len {
			0 => None,
			len => Some(
				len.checked_sub(3 + header_len)
					.context("PES packet length shorter than its header")?,
			),
		};

		let (pts, dts) = match (pts_flag, dts_flag) {
			(false, _) => (None, None),
			(true, false) => (Some(timestamp(optional.get(..5), 0b0010)?), None),
			(true, true) => (
				Some(timestamp(optional.get(..5), 0b0011)?),
				Some(timestamp(optional.get(5..10), 0b0001)?),
			),
		};
		Ok(Self {
			header: &payload[..9 + header_len],
			stream_id,
			pts,
			dts,
			data_len,
			data: &payload[9 + header_len..],
		})
	}
}

impl PesStart<'_> {
	/// Whether `PES_scrambling_control` says the payload is scrambled.
	pub fn scrambled(&self) -> bool {
		self.header.get(6).is_some_and(|flags| flags & 0x30 != 0)
	}

	/// Validate a whole PES for `stream_type` and report additional clock fields that
	/// [`crate::write::rebase`] cannot adjust alongside PTS and DTS, such as
	/// ESCR, a `pack_header_field`, or a TREF (ISO 13818-1 2.4.3.7). Refuses an unbounded PES
	/// that is not video, and a flagged optional field that runs past `PES_header_data_length`.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "the parsed header contains six fixed bytes and all optional field sizes are at most one byte wide"
	)]
	pub fn whole(&self, stream_type: u8) -> Result<Option<&'static str>> {
		let stream_id = self.stream_id;
		let video = matches!(stream_id, 0xe0..=0xef) || (stream_id == 0xfd && is_video_stream_type(stream_type));
		ensure!(
			self.header.get(4..6).context("truncated PES header")? != [0, 0] || video,
			"PES_packet_length 0 on stream_id {stream_id:#04x}, which only a video stream may leave unbounded"
		);
		let Some(fields) = self.header.get(9..) else {
			return Ok(None);
		};
		let flags = self.header[7];
		// Each flagged field in order (Table 2-21): PTS, DTS, ESCR, ES_rate, DSM trick mode,
		// additional_copy_info, previous_PES_CRC; stuffing fills the rest.
		let mut at = [
			(0x80, 5),
			(0x40, 5),
			(0x20, 6),
			(0x10, 3),
			(0x08, 1),
			(0x04, 1),
			(0x02, 2),
		]
		.iter()
		.filter(|&&(flag, _)| flags & flag != 0)
		.map(|&(_, len)| len)
		.sum::<usize>();
		let mut clock = (flags & 0x20 != 0).then_some("ESCR");
		if flags & 0x01 != 0 {
			let read = |at: usize| fields.get(at).copied().context("PES extension runs past its header");
			let extension = read(at)?;
			at += 1;
			// PES_private_data, then pack_header_field behind its own length byte.
			if extension & 0x80 != 0 {
				at += 16;
			}
			if extension & 0x40 != 0 {
				clock = clock.or(Some("pack_header_field"));
				at += 1 + usize::from(read(at)?);
			}
			// program_packet_sequence_counter and P-STD_buffer.
			at += 2 * usize::from(extension & 0x20 != 0) + 2 * usize::from(extension & 0x10 != 0);
			if extension & 0x01 != 0 {
				let len = usize::from(read(at)? & 0x7f);
				// A set stream_id_extension_flag with a clear tref_extension_flag says a TREF
				// follows.
				if len > 0 && read(at + 1)? & 0x81 == 0x80 {
					clock = clock.or(Some("TREF"));
				}
				at += 1 + len;
			}
		}
		ensure!(
			at <= fields.len(),
			"PES optional fields need {at} bytes where PES_header_data_length gives {}",
			fields.len()
		);
		Ok(clock)
	}
}

/// Whether a PES of `stream_id` carries the optional header: all but program_stream_map,
/// padding, private_stream_2, the ECM and EMM streams, DSMCC, H.222.1 type E and the program
/// stream directory (ISO 13818-1 table 2-21).
pub fn has_optional_header(stream_id: u8) -> bool {
	!matches!(stream_id, 0xbc | 0xbe | 0xbf | 0xf0 | 0xf1 | 0xf2 | 0xf8 | 0xff)
}

/// Whether a PMT `stream_type` carries video (ISO 13818-1 Table 2-34, AVS's 0x42, Dirac's 0xD1,
/// and VC-1's 0xEA), whose PES alone may leave `PES_packet_length` unbounded. A video stream
/// carried under a private stream type (0x06 with a registration descriptor) is not recognized.
pub fn is_video_stream_type(stream_type: u8) -> bool {
	matches!(
		stream_type,
		0x01 | 0x02 | 0x10 | 0x1b | 0x1e..=0x26 | 0x28..=0x2b | 0x31..=0x35 | 0x42 | 0xd1 | 0xea
	)
}

/// A 33-bit PTS or DTS behind its 4-bit prefix and three marker bits.
fn timestamp(bytes: Option<&[u8]>, prefix: u8) -> Result<u64> {
	let bytes = bytes
		.and_then(|bytes| bytes.first_chunk::<5>())
		.context("PES header truncated")?;
	ensure!(bytes[0] >> 4 == prefix, "unexpected PES timestamp prefix");
	ensure!(
		bytes[0] & 1 == 1 && bytes[2] & 1 == 1 && bytes[4] & 1 == 1,
		"unexpected PES timestamp marker bit"
	);
	Ok((u64::from(bytes[0] >> 1 & 0x07) << 30)
		| (u64::from(bytes[1]) << 22)
		| (u64::from(bytes[2] >> 1) << 15)
		| (u64::from(bytes[3]) << 7)
		| u64::from(bytes[4] >> 1))
}

/// A long-form section with a valid CRC around `body`.
#[cfg(test)]
pub fn section(table_id: u8, extension: u16, version: u8, number: u8, last: u8, body: &[u8]) -> Vec<u8> {
	let len = 5 + body.len() + 4;
	let mut out = vec![table_id, 0xb0 | (len >> 8) as u8, len as u8];
	out.extend_from_slice(&extension.to_be_bytes());
	out.extend_from_slice(&[0xc1 | (version << 1), number, last]);
	out.extend_from_slice(body);
	let crc = checksum(&out);
	out.extend_from_slice(&crc.to_be_bytes());
	out
}

#[cfg(test)]
mod test;
