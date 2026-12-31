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

use super::error::{Context, Result, malformed, unsupported};
use crate::descriptor::Descriptor;
use crate::engine::{self, Collection, Fold, SectionError, Stills};
use crate::work::work;

/// CRC-32/MPEG-2 (ISO/IEC 13818-1 Annex A), MSB first with no final XOR.
pub(crate) fn checksum(bytes: &[u8]) -> u32 {
	crate::engine::crc32(bytes)
}

/// Whether a section's trailing CRC-32/MPEG-2 matches the bytes before it.
pub fn crc_ok(section: &[u8]) -> bool {
	section.len() >= 4 && checksum(section) == 0
}

fn section_error(error: SectionError) -> crate::Error {
	match error {
		SectionError::Descriptor => unsupported!("PSI descriptor exceeds 255 bytes"),
		SectionError::Loop => unsupported!("PSI descriptor loop exceeds 4095 bytes"),
		SectionError::Length => unsupported!("PAT/PMT section exceeds 1021 bytes"),
		SectionError::OutOfMemory => crate::Error::OutOfMemory,
	}
}

/// Encode the exporter's single-program PAT independently of TS packet boundaries.
pub fn encode_pat(pat: &Pat, version: crate::packet::VersionNumber) -> Result<bytes::Bytes> {
	let mut section = Vec::new();
	let encoded = (|| {
		engine::begin_section(&mut section, PAT_TABLE_ID, pat.transport_stream_id, version.as_u8())?;
		for entry in &pat.programs {
			section.extend_from_slice(&entry.program_number.to_be_bytes());
			engine::put_pid(&mut section, entry.pmt_pid.as_u16())?;
		}
		engine::finish_section(&mut section)
	})();
	encoded.map_err(section_error)?;
	Ok(section.into())
}

/// Encode a PMT at `version`, rejecting descriptor or table lengths that MPEG-TS cannot represent.
pub fn encode_pmt(pmt: &Pmt, version: crate::packet::VersionNumber) -> Result<bytes::Bytes> {
	let mut section = Vec::new();
	let encoded = (|| {
		engine::begin_section(&mut section, PMT_TABLE_ID, pmt.program_number, version.as_u8())?;
		engine::put_pid(&mut section, pmt.pcr_pid.unwrap_or(Pid::NULL).as_u16())?;
		encode_descriptors(&mut section, &pmt.program_info)?;
		for stream in &pmt.streams {
			section.push(stream.stream_type);
			engine::put_pid(&mut section, stream.pid.as_u16())?;
			encode_descriptors(&mut section, &stream.descriptors)?;
		}
		engine::finish_section(&mut section)
	})();
	encoded.map_err(section_error)?;
	Ok(section.into())
}

fn encode_descriptors(out: &mut Vec<u8>, descriptors: &[Descriptor]) -> Result<(), SectionError> {
	let lengths = descriptors.iter().map(|d| d.data.len().saturating_add(2));
	engine::put_loop(out, lengths.fold(0, usize::saturating_add))?;
	for descriptor in descriptors {
		engine::put_descriptor(out, descriptor.tag, &descriptor.data)?;
	}
	Ok(())
}

/// The table_id of a PAT section.
pub const PAT_TABLE_ID: u8 = 0x00;
/// The table_id of a PMT section.
pub const PMT_TABLE_ID: u8 = 0x02;

/// What a PAT or PMT section carries between its header and its CRC.
fn body(section: &[u8]) -> Option<&[u8]> {
	section.get(8..section.len().checked_sub(4)?)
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
	collection: Collection,
	transport_stream_id: u16,
	/// By section_number, each shared with every clone.
	entries: BTreeMap<u8, Arc<[Association]>>,
}

impl Sections {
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
			if let Some(sections) = self.sections.as_ref().filter(|sections| sections.collection.complete()) {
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
	fn section(&mut self, section: &[u8]) -> Option<bool> {
		let header = engine::pat_section(section)?;
		let (entries, _) = body(section)?.as_chunks::<4>();
		work(entries.len());
		let entries = entries.iter().map(|entry| Association {
			program_number: u16::from_be_bytes([entry[0], entry[1]]),
			pmt_pid: Pid::field([entry[2], entry[3]]),
		});
		if let Some(sections) = &mut self.sections {
			let held = sections.entries.get(&header.number);
			let same = held.is_some_and(|held| held.iter().copied().eq(entries.clone()));
			let mut collection = sections.collection;
			match collection.fold(header, same) {
				Fold::Repeats => return Some(false),
				Fold::Adds => {
					// Another clone still holding these sections costs a copy of at most 256 pointers.
					let sections = Arc::make_mut(sections);
					sections.collection = collection;
					sections.entries.insert(header.number, entries.collect());
					return Some(true);
				}
				Fold::Replaces => {}
			}
		}
		self.sections = Some(Arc::new(Sections {
			collection: Collection::new(header),
			transport_stream_id: header.stream,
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
		let (hold, stills) = engine::hold(self.stream_type);
		let still = match stills {
			Stills::Never => false,
			Stills::Always => true,
			Stills::Declared(tag) => (self.descriptors.iter())
				.any(|descriptor| descriptor.tag == tag && engine::stills(tag, &descriptor.data)),
		};
		Duration::from_secs(if still { 60 } else { hold })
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
	/// claims more than one section (a PMT never does), one longer than a PMT section may be
	/// (1,024 bytes), or one whose lengths overrun it.
	#[expect(
		clippy::indexing_slicing,
		reason = "program and stream headers are checked before reading, loops are length-checked and indices refer to inserted streams"
	)]
	pub fn parse(section: &[u8]) -> Option<Self> {
		let program_number = engine::pmt_program(section)?;
		let body = body(section)?;
		let (clock, end) = crate::engine::info(body, false)?;
		let pcr_pid = Some(Pid(clock)).filter(|&pid| pid != Pid::NULL);
		let program_info = descriptors(&body[4..end])?;
		let mut rest = &body[end..];
		let mut streams = Vec::new();
		// A PID the loop lists again takes the later entry, in the earlier one's place.
		let mut index = HashMap::new();
		while !rest.is_empty() {
			work(1);
			let (pid, end) = crate::engine::info(rest, true)?;
			let es = Es {
				stream_type: rest[0],
				pid: Pid(pid),
				descriptors: descriptors(&rest[5..end])?,
			};
			match index.entry(es.pid) {
				Entry::Occupied(entry) => streams[*entry.get()] = es,
				Entry::Vacant(entry) => {
					entry.insert(streams.len());
					streams.push(es);
				}
			}
			rest = &rest[end..];
		}
		Some(Self {
			program_number,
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
		let (tag, end) = crate::engine::descriptor(data)?;
		let body = &data[2..end];
		out.push(Descriptor {
			tag,
			data: bytes::Bytes::copy_from_slice(body),
		});
		data = &data[end..];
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

fn pes_error(error: crate::engine::PesError) -> crate::Error {
	use crate::engine::PesError::*;
	crate::Error::Malformed(
		match error {
			Prefix => "missing PES start code prefix",
			Marker => "unexpected PES header marker bits",
			Dts => "PES DTS without a PTS",
			Length => "PES packet length shorter than its header",
			Truncated => "PES header truncated",
			TimePrefix => "unexpected PES timestamp prefix",
			TimeMarker => "unexpected PES timestamp marker bit",
			Extension => "PES extension runs past its header",
		}
		.into(),
	)
}

impl<'a> PesStart<'a> {
	/// The next header boundary needed before parsing, capped by the 8-bit optional length.
	pub fn header_len(payload: &[u8]) -> Result<usize> {
		crate::engine::header_len(payload).map_err(pes_error)
	}

	/// Parse a complete clear PES header and its following payload.
	///
	/// Optional fields this demux has no use for (ESCR, ES rate, trick mode, copy info, the
	/// PES CRC, extensions, stuffing) are skipped by `PES_header_data_length`. Incomplete headers
	/// must be assembled before parsing; malformed headers are refused. A scrambled one parses,
	/// for its stream to refuse: [`Self::scrambled`].
	pub fn parse(payload: &'a [u8]) -> Result<Self> {
		let (len, stream_id, pts, dts, data_len) = crate::engine::pes_start(payload).map_err(pes_error)?;
		let (header, data) = payload.split_at_checked(len).context("PES header truncated")?;
		Ok(Self {
			header,
			stream_id,
			pts,
			dts,
			data_len,
			data,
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
	pub fn whole(&self, stream_type: u8) -> Result<Option<&'static str>> {
		use crate::engine::{ClockField, WholeError};
		let clock = engine::whole(self.header, stream_type).map_err(|error| match error {
			WholeError::Truncated => malformed!("truncated PES header"),
			WholeError::Unbounded => malformed!(
				"PES_packet_length 0 on stream_id {:#04x}, which only a video stream may leave unbounded",
				self.stream_id
			),
			WholeError::Extension => malformed!("PES extension runs past its header"),
			WholeError::Fields(at, given) => {
				malformed!("PES optional fields need {at} bytes where PES_header_data_length gives {given}")
			}
		})?;
		Ok(clock.map(|field| match field {
			ClockField::Escr => "ESCR",
			ClockField::Pack => "pack_header_field",
			ClockField::Tref => "TREF",
		}))
	}
}

/// Whether a PES of `stream_id` carries the optional header: all but program_stream_map,
/// padding, private_stream_2, the ECM and EMM streams, DSMCC, H.222.1 type E and the program
/// stream directory (ISO 13818-1 table 2-21).
pub fn has_optional_header(stream_id: u8) -> bool {
	crate::engine::optional(stream_id)
}

/// Whether a PMT `stream_type` carries video (ISO 13818-1 Table 2-34, AVS's 0x42, Dirac's 0xD1,
/// and VC-1's 0xEA), whose PES alone may leave `PES_packet_length` unbounded. A video stream
/// carried under a private stream type (0x06 with a registration descriptor) is not recognized.
pub fn is_video_stream_type(stream_type: u8) -> bool {
	crate::engine::video(stream_type)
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
