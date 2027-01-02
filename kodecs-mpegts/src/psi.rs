//! PAT, PMT, and PES header parsing for the importer's demux.
//!
//! Sections arrive whole from the importer's reassembler, so a table spanning packets or
//! sitting behind a nonzero pointer_field parses like any other. A PAT or PMT section is
//! used only when its CRC-32/MPEG-2 matches: a corrupt one is dropped whole, and the last
//! good table stays in force until a repetition replaces it.

use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

use crate::Pid;

use super::error::{Context, Result, malformed, unsupported};
use crate::descriptor::Descriptor;
#[cfg(test)]
use crate::engine::Stills;
use crate::engine::{self, OutOfMemory, SectionError};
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
			engine::put_program(&mut section, entry.program_number, entry.pmt_pid.as_u16())?;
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
			engine::put_stream(&mut section, stream.stream_type, stream.pid.as_u16())?;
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

fn overlay_pat(overlay: &engine::PatOverlay, base: Option<&engine::PatTable>) -> Result<Pat, OutOfMemory> {
	let last = overlay.last(base);
	let mut count = 0usize;
	for num in 0..=last {
		if let Some(entries) = overlay.section_entries(base, num) {
			count = count.saturating_add(entries.len());
		}
	}
	work(count);
	let mut programs = Vec::new();
	programs.try_reserve_exact(count).map_err(|_| crate::engine::oom())?;
	for num in 0..=last {
		if let Some(entries) = overlay.section_entries(base, num) {
			for &[program_number, pid] in entries {
				programs.push(Association {
					program_number,
					pmt_pid: Pid(pid),
				});
			}
		}
	}
	Ok(Pat {
		transport_stream_id: overlay.stream(base),
		programs,
	})
}

/// Collects PAT sections until every section of one version has arrived.
///
/// A PAT that needs more than one section is complete only once all of them are in, so a
/// program is never missed for having been listed in a section still on its way.
///
/// Clones share the sections collected, so one is cheap however large the table is.
#[derive(Clone, Default)]
pub(crate) struct PatAssembler {
	table: Option<Arc<engine::PatTable>>,
}

impl PatAssembler {
	pub(crate) fn table(&self) -> Option<&engine::PatTable> {
		self.table.as_deref()
	}

	/// Fold in the CRC-protected PAT sections one packet completed, reporting the last whole
	/// table among them. `None` while sections are missing.
	///
	/// The table is built at most once, and only when it changed. A revision arrives under
	/// another version, so a section that differs from the one held under its number starts the
	/// table over: each table built has had every section sent for it.
	#[cfg(test)]
	pub fn push<'a>(&mut self, sections: impl IntoIterator<Item = &'a [u8]>) -> Result<Option<PatUpdate>, OutOfMemory> {
		self.push_checked(sections, true)
	}

	pub(crate) fn push_verified<'a>(
		&mut self,
		sections: impl IntoIterator<Item = &'a [u8]>,
	) -> Result<Option<PatUpdate>, OutOfMemory> {
		self.push_checked(sections, false)
	}

	fn push_checked<'a>(
		&mut self,
		sections: impl IntoIterator<Item = &'a [u8]>,
		verify_crc: bool,
	) -> Result<Option<PatUpdate>, OutOfMemory> {
		let mut iter = sections.into_iter();
		let Some(first) = iter.next() else {
			return Ok(None);
		};
		// Fast path: the common case is one repeated section of an already-complete PAT.
		let mut pending_first = Some(first);
		let mut saw_repeated = false;
		if let Some(table) = self.table.as_deref() {
			let mut cur = first;
			loop {
				match table.check_repeat(cur, verify_crc) {
					1 => {}
					2 => {
						work(cur.len());
						saw_repeated = true;
					}
					_ => {
						pending_first = Some(cur);
						break;
					}
				}
				match iter.next() {
					Some(next) => cur = next,
					None => {
						return Ok(saw_repeated.then_some(PatUpdate::Repeated));
					}
				}
			}
		}
		self.push_changed(pending_first.into_iter().chain(iter), verify_crc, saw_repeated)
	}

	#[cold]
	#[inline(never)]
	fn push_changed<'a>(
		&mut self,
		sections: impl IntoIterator<Item = &'a [u8]>,
		verify_crc: bool,
		mut saw_repeated: bool,
	) -> Result<Option<PatUpdate>, OutOfMemory> {
		let mut overlay = engine::PatOverlay::new();
		let mut whole_pat = None;
		let mut changed = false;
		{
			let base = self.table.as_deref();
			for section in sections {
				let Some(new) = overlay.fold(base, section, verify_crc)? else {
					continue;
				};
				work(section.len());
				if overlay.complete(base) {
					changed |= new;
					if changed {
						if new || whole_pat.is_none() {
							whole_pat = Some(overlay_pat(&overlay, base)?);
						}
					} else {
						saw_repeated = true;
					}
				}
			}
		}
		if overlay.touched() {
			match &mut self.table {
				Some(arc) => {
					if let Some(table) = Arc::get_mut(arc) {
						overlay.commit(table)?;
					} else if overlay.replaced() {
						let mut fresh = engine::PatTable::new();
						overlay.commit(&mut fresh)?;
						*arc = Arc::new(fresh);
					} else {
						let mut cloned = arc.try_clone()?;
						overlay.commit(&mut cloned)?;
						*arc = Arc::new(cloned);
					}
				}
				None => {
					let mut fresh = engine::PatTable::new();
					overlay.commit(&mut fresh)?;
					self.table = Some(Arc::new(fresh));
				}
			}
		}
		if let Some(pat) = whole_pat {
			Ok(Some(PatUpdate::Changed(pat)))
		} else if saw_repeated {
			Ok(Some(PatUpdate::Repeated))
		} else {
			Ok(None)
		}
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
#[cfg(test)]
pub(crate) const HOLD: Duration = Duration::from_secs(1);

#[cfg(test)]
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
	pub fn parse(section: &[u8]) -> Option<Self> {
		Self::try_parse(section).ok().flatten()
	}

	/// Parse a PMT through the bounded core, preserving allocation failure for the demux path.
	pub(crate) fn try_parse(section: &[u8]) -> Result<Option<Self>, OutOfMemory> {
		Self::try_parse_checked(section, true)
	}

	pub(crate) fn try_parse_checked(section: &[u8], verify_crc: bool) -> Result<Option<Self>, OutOfMemory> {
		let Some(map) = engine::program_map_checked(section, verify_crc)? else {
			return Ok(None);
		};
		work(map.stream_count().saturating_add(map.descriptor_count()));
		Self::from_map(section, &map)
	}

	pub(crate) fn from_map(section: &[u8], map: &engine::ProgramMap) -> Result<Option<Self>, OutOfMemory> {
		let descriptors = |first: usize, last: usize| -> Result<Option<Vec<Descriptor>>, OutOfMemory> {
			let count = last.saturating_sub(first);
			let mut out = Vec::new();
			if count > 0 {
				out.try_reserve_exact(count).map_err(|_| crate::engine::oom())?;
				for i in first..last {
					let Some(descriptor) = map.descriptor(i) else {
						return Ok(None);
					};
					let Some(data) = section.get(descriptor.start..descriptor.end) else {
						return Ok(None);
					};
					let mut copy = Vec::new();
					copy.try_reserve_exact(data.len()).map_err(|_| crate::engine::oom())?;
					copy.extend_from_slice(data);
					out.push(Descriptor {
						tag: descriptor.tag,
						data: copy.into(),
					});
				}
			}
			Ok(Some(out))
		};
		let Some(program_info) = descriptors(0, map.info())? else {
			return Ok(None);
		};
		let stream_count = map.stream_count();
		let mut streams = Vec::new();
		if stream_count > 0 {
			streams
				.try_reserve_exact(stream_count)
				.map_err(|_| crate::engine::oom())?;
			for i in 0..stream_count {
				let Some(stream) = map.stream(i) else {
					return Ok(None);
				};
				let Some(descriptors) = descriptors(stream.first, stream.last)? else {
					return Ok(None);
				};
				streams.push(Es {
					stream_type: stream.kind,
					pid: Pid(stream.pid),
					descriptors,
				});
			}
		}
		Ok(Some(Self {
			program_number: map.program(),
			pcr_pid: Some(Pid(map.clock())).filter(|&pid| pid != Pid::NULL),
			program_info,
			streams,
		}))
	}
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

pub(crate) fn pes_error(error: crate::engine::PesError) -> crate::Error {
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
		crate::engine::scrambled(self.header)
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
