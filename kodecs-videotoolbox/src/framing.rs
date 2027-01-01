use crate::{Codec, Error, Range};
use bytes::Bytes;
use kodecs_h264::NaluType;
use kodecs_h265::{Nalu, Units};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Set {
	Vps,
	Sps,
	Pps,
}

enum Kind {
	Set(Set),
	Picture {
		keyframe: bool,
		rasl: bool,
		cra: bool,
		bla: bool,
	},
	Sei,
	/// An access unit delimiter, which only comes first.
	Delimiter,
	/// An HEVC end of sequence or bitstream, after which a CRA starts afresh.
	End,
	Other,
	Skip,
}

fn kind(codec: Codec, raw: &[u8]) -> Result<Kind, Error> {
	let bad = Error::Bitstream("invalid NAL header or missing payload");
	let k = match codec {
		Codec::H264 => {
			let n = kodecs_h264::Nalu::new(raw, raw.len()).map_err(|_| bad)?;
			match n.header.type_ {
				NaluType::Sps => Kind::Set(Set::Sps),
				NaluType::Pps => Kind::Set(Set::Pps),
				NaluType::SliceIdr => Kind::Picture {
					keyframe: true,
					rasl: false,
					cra: false,
					bla: false,
				},
				NaluType::Slice => Kind::Picture {
					keyframe: false,
					rasl: false,
					cra: false,
					bla: false,
				},
				NaluType::Sei => Kind::Sei,
				NaluType::AuDelimiter => Kind::Delimiter,
				NaluType::SeqEnd | NaluType::StreamEnd | NaluType::FillerData => Kind::Other,
				NaluType::PrefixUnit
				| NaluType::SliceAux
				| NaluType::SliceExt
				| NaluType::SliceDepth
				| NaluType::SpsExt
				| NaluType::SubsetSps
				| NaluType::DepthSps
				| NaluType::Reserved(_)
				| NaluType::Unspecified(_) => Kind::Skip,
				NaluType::SliceDpa | NaluType::SliceDpb | NaluType::SliceDpc => {
					return Err(Error::Bitstream("unsupported AVC slice partition"));
				}
				_ => Kind::Skip,
			}
		}
		Codec::H265 => {
			let n = kodecs_h265::Nalu::new(raw, raw.len()).map_err(|_| bad)?;
			if n.layer() != 0 {
				return Ok(Kind::Skip);
			}
			match n.kind() {
				32 => Kind::Set(Set::Vps),
				33 => Kind::Set(Set::Sps),
				34 => Kind::Set(Set::Pps),
				36 | 37 => Kind::End,
				39 | 40 => Kind::Sei,
				35 => Kind::Delimiter,
				38 => Kind::Other,
				8 | 9 => Kind::Picture {
					keyframe: false,
					rasl: true,
					cra: false,
					bla: false,
				},
				41..=63 => Kind::Skip,
				_ if n.is_slice() => Kind::Picture {
					keyframe: n.is_irap(),
					rasl: false,
					cra: n.kind() == 21,
					bla: (16..=18).contains(&n.kind()),
				},
				_ => Kind::Skip,
			}
		}
	};
	let header = match codec {
		Codec::H264 => 1,
		Codec::H265 => 2,
	};
	if !matches!(k, Kind::Sei | Kind::Delimiter | Kind::End | Kind::Other | Kind::Skip) && raw.len() <= header {
		return Err(Error::Bitstream("missing NAL payload"));
	}
	Ok(k)
}

/// Read a PPS's ID, which needs no SPS.
fn pps_id(codec: Codec, nal: &[u8]) -> Result<u8, Error> {
	const BAD: Error = Error::Bitstream("invalid PPS ID");
	match codec {
		Codec::H264 => {
			let nalu = kodecs_h264::Nalu::new(nal, nal.len()).map_err(|_| BAD)?;
			let rbsp = kodecs_h264::unescape(nalu.payload, nal.len()).map_err(|_| BAD)?;
			let (id, _) = kodecs_h264::Pps::ids(&rbsp).map_err(|_| BAD)?;
			Ok(id)
		}
		Codec::H265 => {
			let nalu = kodecs_h265::Nalu::new(nal, nal.len()).map_err(|_| BAD)?;
			kodecs_h265::Pps::peek_id(&nalu).map_err(|_| BAD)
		}
	}
}

/// A single active sequence: one VPS (HEVC only) and SPS, and a PPS for each ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterSets {
	codec: Codec,
	vps: Option<Vec<u8>>,
	sps: Option<Vec<u8>>,
	pps: BTreeMap<u8, Vec<u8>>,
	/// SEI from an encoder's format description, repeated on each keyframe.
	sei: Vec<Vec<u8>>,
}

impl ParameterSets {
	/// Empty set for a stream of this codec.
	pub fn new(codec: Codec) -> Self {
		Self {
			codec,
			vps: None,
			sps: None,
			pps: BTreeMap::new(),
			sei: Vec::new(),
		}
	}

	fn add(&mut self, set: Set, nal: &[u8]) -> Result<(), Error> {
		let kept = match set {
			Set::Vps => self.vps.get_or_insert_with(|| nal.to_vec()),
			Set::Sps => self.sps.get_or_insert_with(|| nal.to_vec()),
			Set::Pps => self.pps.entry(pps_id(self.codec, nal)?).or_insert_with(|| nal.to_vec()),
		};
		if kept != nal {
			return Err(Error::Bitstream("conflicting parameter sets"));
		}
		Ok(())
	}

	/// Read the raw, unprefixed parameter-set NALs from a format description.
	/// It may also list SEI, which each keyframe then repeats.
	pub fn from_nals<'a>(codec: Codec, nals: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, Error> {
		let mut sets = Self::new(codec);
		for nal in nals {
			match kind(codec, nal)? {
				Kind::Set(set) => sets.add(set, nal)?,
				Kind::Sei => sets.sei.push(nal.to_vec()),
				Kind::Skip => {}
				_ => return Err(Error::Bitstream("expected a parameter set")),
			}
		}
		Ok(sets)
	}

	/// Merge the sets present in a later access unit. Returns whether any changed.
	/// A new SPS that arrives with its PPSs replaces every earlier PPS.
	pub fn update(&mut self, newer: Self) -> Result<bool, Error> {
		if self.codec != newer.codec {
			return Err(Error::Bitstream("codec changed"));
		}
		let mut changed = false;
		if newer.sps.is_some() && self.sps != newer.sps && !newer.pps.is_empty() {
			self.pps.clear();
		}
		for (slot, value) in [(&mut self.vps, newer.vps), (&mut self.sps, newer.sps)] {
			if value.is_some() && *slot != value {
				*slot = value;
				changed = true;
			}
		}
		for (id, value) in newer.pps {
			if self.pps.get(&id) != Some(&value) {
				self.pps.insert(id, value);
				changed = true;
			}
		}
		Ok(changed)
	}

	/// Complete SPS and PPSs in ID order, preceded by VPS for HEVC.
	pub fn ordered(&self) -> Result<Vec<&[u8]>, Error> {
		const MISSING: Error = Error::Bitstream("incomplete parameter sets");
		let mut sets = Vec::with_capacity(2 + self.pps.len());
		if self.codec == Codec::H265 {
			sets.push(self.vps.as_deref().ok_or(MISSING)?);
		}
		sets.push(self.sps.as_deref().ok_or(MISSING)?);
		if self.pps.is_empty() {
			return Err(MISSING);
		}
		sets.extend(self.pps.values().map(Vec::as_slice));
		Ok(sets)
	}

	#[cfg(any(test, feature = "fuzz", target_vendor = "apple"))]
	pub(crate) fn has_sequence(&self) -> bool {
		self.sps.is_some()
	}

	/// Read the maximum presentation reorder depth and video signal range from the SPS.
	/// As specified by AVC and HEVC, a missing full-range flag defaults to video range.
	pub fn sequence(&self) -> Result<(usize, Range), Error> {
		let raw = self.sps.as_deref().ok_or(Error::Bitstream("missing SPS"))?;
		let (depth, full) = match self.codec {
			Codec::H264 => {
				match kodecs_h264::Sps::parse(raw, raw.len()) {
					Ok(sps) => {
						// Check only what NV12 output needs. The session refuses
						// any interlacing, profile or level it cannot decode.
						if sps.chroma_format_idc != 1 || sps.bit_depth_luma != 8 || sps.bit_depth_chroma != 8 {
							return Err(Error::Bitstream("expected 8-bit AVC 4:2:0"));
						}
						let limits =
							kodecs_h264::dpb::Limits::new(&sps).map_err(|_| Error::Bitstream("invalid AVC DPB"))?;
						(
							limits.reorder(),
							sps.vui.and_then(|v| v.video_signal).is_some_and(|v| v.full_range),
						)
					}
					Err(_) => {
						// SpsMetadata deliberately retains the catalog prefix when the
						// VUI or trailing syntax is damaged. A malformed VUI cannot
						// safely provide a reorder or range declaration, so use the
						// bounded AVC maximum and the video-range default.
						let metadata = kodecs_h264::SpsMetadata::parse(raw, raw.len())
							.map_err(|_| Error::Bitstream("invalid AVC SPS"))?;
						if metadata.vui.is_ok() {
							return Err(Error::Bitstream("invalid AVC SPS"));
						}
						if metadata.chroma_format_idc != 1
							|| metadata.bit_depth_luma != 8
							|| metadata.bit_depth_chroma != 8
						{
							return Err(Error::Bitstream("expected 8-bit AVC 4:2:0"));
						}
						(16, false)
					}
				}
			}
			Codec::H265 => {
				let nalu = kodecs_h265::Nalu::new(raw, raw.len()).map_err(|_| Error::Bitstream("invalid HEVC SPS"))?;
				match kodecs_h265::Sps::parse(&nalu) {
					Ok(sps) => {
						if sps.chroma_format_idc != 1
							|| sps.bit_depth_luma_minus8 != 0
							|| sps.bit_depth_chroma_minus8 != 0
						{
							return Err(Error::Bitstream("expected 8-bit HEVC 4:2:0"));
						}
						let depth = sps.max_num_reorder_pics[usize::from(sps.max_sub_layers_minus1)];
						// H.265 A.4.2 caps the DPB at 16 pictures.
						if depth >= 16 {
							return Err(Error::Bitstream("invalid HEVC reorder depth"));
						}
						(
							usize::from(depth),
							sps.vui
								.and_then(|v| v.video_signal)
								.is_some_and(|v| v.video_full_range_flag),
						)
					}
					Err(_) => {
						let metadata =
							kodecs_h265::SpsMetadata::parse(&nalu).map_err(|_| Error::Bitstream("invalid HEVC SPS"))?;
						if metadata.chroma_format_idc != 1
							|| metadata.bit_depth_luma_minus8 != 0
							|| metadata.bit_depth_chroma_minus8 != 0
						{
							return Err(Error::Bitstream("expected 8-bit HEVC 4:2:0"));
						}
						let depth = metadata.max_num_reorder_pics[usize::from(metadata.max_sub_layers_minus1)];
						if depth >= 16 {
							return Err(Error::Bitstream("invalid HEVC reorder depth"));
						}
						let full = metadata
							.vui
							.as_ref()
							.ok()
							.and_then(Option::as_ref)
							.is_some_and(|v| v.video_signal.is_some_and(|s| s.video_full_range_flag));
						(usize::from(depth), full)
					}
				}
			}
		};
		Ok((depth, if full { Range::Full } else { Range::Video }))
	}
}

/// The units of an H.265 access unit. [`Units`] skips those with a damaged header, so this fails
/// unless each start code leads to the unit it returns and only zeros follow the last.
pub(crate) fn h265_units(stream: &[u8]) -> Result<Vec<Nalu<'_>>, Error> {
	const INVALID: Error = Error::Bitstream("invalid Annex B");
	let mut units = Units::new(stream);
	let mut found = Vec::new();
	loop {
		let start = stream.len() - units.left();
		let unit = units.next(stream.len()).map_err(|_| INVALID)?;
		let read = &stream[start..stream.len() - units.left()];
		match (unit, read.iter().position(|&byte| byte != 0)) {
			(None, None) => return Ok(found),
			(Some(unit), Some(zeros @ 2..)) if read[zeros] == 1 && read[zeros + 1..].starts_with(unit.data()) => {
				found.push(unit);
			}
			_ => return Err(INVALID),
		}
	}
}

/// The NAL units of an Annex B access unit, without start codes or the zeros after them.
fn split(codec: Codec, mut input: &[u8]) -> Result<Vec<&[u8]>, Error> {
	match codec {
		Codec::H264 => {
			let budget = input.len();
			let mut nals = Vec::new();
			while let Some(nal) =
				kodecs_h264::split_annex_b(&mut input, budget).map_err(|_| Error::Bitstream("invalid Annex B"))?
			{
				nals.push(nal);
			}
			Ok(nals)
		}
		Codec::H265 => Ok(h265_units(input)?.iter().map(Nalu::data).collect()),
	}
}

/// An Annex B access unit split into the two inputs to Core Media.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessUnit {
	/// Parameter sets carried inline, possibly incomplete.
	pub parameters: ParameterSets,
	/// Other NALs with four-byte big-endian lengths, including SEI and delimiters.
	pub sample: Vec<u8>,
	/// True for an AVC IDR or HEVC random access picture.
	pub keyframe: bool,
	/// False on a headers-only submission.
	pub has_picture: bool,
	pub(crate) rasl: bool,
	pub(crate) cra: bool,
	pub(crate) bla: bool,
	/// An HEVC end of sequence before or after the picture.
	pub(crate) ends: (bool, bool),
}

impl AccessUnit {
	/// Accept three- and four-byte start codes, leading zeros and trailing padding.
	pub fn parse(codec: Codec, input: &[u8]) -> Result<Self, Error> {
		if !matches!(input.iter().position(|&b| b != 0), Some(i) if i >= 2 && input[i] == 1) {
			return Err(Error::Bitstream("expected Annex B"));
		}
		let mut parameters = ParameterSets::new(codec);
		let mut sample = Vec::with_capacity(input.len());
		let mut picture = None;
		let mut ends = (false, false);
		for nal in split(codec, input)? {
			match kind(codec, nal)? {
				Kind::Set(set) => {
					if picture.is_some() {
						return Err(Error::Bitstream("parameter set after picture"));
					}
					parameters.add(set, nal)?;
					continue;
				}
				Kind::Picture {
					keyframe,
					rasl,
					cra,
					bla,
				} => record_picture(codec, &mut picture, keyframe, rasl, cra, bla)?,
				Kind::End if picture.is_some() => ends.1 = true,
				Kind::End => ends.0 = true,
				Kind::Sei | Kind::Delimiter | Kind::Other => {}
				Kind::Skip => continue,
			}
			let size = u32::try_from(nal.len()).map_err(|_| Error::Bitstream("NAL length exceeds u32"))?;
			sample.extend_from_slice(&size.to_be_bytes());
			sample.extend_from_slice(nal);
		}
		Ok(Self {
			parameters,
			sample,
			keyframe: picture.is_some_and(|(keyframe, ..)| keyframe),
			has_picture: picture.is_some(),
			rasl: picture.is_some_and(|(_, rasl, ..)| rasl),
			cra: picture.is_some_and(|(_, _, cra, _)| cra),
			bla: picture.is_some_and(|(_, _, _, bla)| bla),
			ends,
		})
	}
}

/// Which HEVC RASL pictures reference a GOP the decoder does not hold: those of
/// a BLA, and of a CRA that starts a sequence (`NoRaslOutputFlag`, H.265 8.1.3).
#[cfg(any(test, feature = "fuzz", target_vendor = "apple"))]
#[derive(Default)]
pub(crate) struct Rasl {
	skip: bool,
	ended: bool,
}

#[cfg(any(test, feature = "fuzz", target_vendor = "apple"))]
impl Rasl {
	/// Whether to skip this unit's picture. `restart` means that a random access
	/// picture here has no usable earlier GOP: a new session or timeline.
	pub fn skips(&mut self, unit: &AccessUnit, restart: bool) -> bool {
		self.ended |= unit.ends.0;
		if unit.keyframe {
			self.skip = unit.bla || (unit.cra && (restart || self.ended));
		}
		if unit.has_picture {
			self.ended = false;
		}
		self.ended |= unit.ends.1;
		unit.rasl && self.skip
	}
}

fn record_picture(
	codec: Codec,
	picture: &mut Option<(bool, bool, bool, bool)>,
	keyframe: bool,
	rasl: bool,
	cra: bool,
	bla: bool,
) -> Result<(), Error> {
	let current = (keyframe, rasl, cra, bla);
	if let Some(old) = picture {
		// The second field of an AVC IDR picture may be a P field (7.4.1.2.4).
		if codec == Codec::H264 && old.0 && !keyframe {
			return Ok(());
		}
		if old.0 != keyframe {
			return Err(Error::Bitstream("mixed random access and delta slices"));
		}
		if *old != current {
			return Err(Error::Bitstream("mixed picture types"));
		}
	}
	*picture = Some(current);
	Ok(())
}

/// One encoded Annex B picture. Keyframes include the format's parameter sets.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncodedFrame {
	/// The timestamp the frame was submitted with.
	pub timestamp: u64,
	/// NALs with four-byte start codes.
	pub payload: Bytes,
	/// Contains an IDR (AVC) or random access picture (HEVC).
	pub keyframe: bool,
}

impl EncodedFrame {
	/// Convert an AVCC/HVCC sample with 1-, 2- or 4-byte lengths. Reject the
	/// whole sample if even the last length or NAL is incomplete.
	pub fn from_sample(
		parameters: &ParameterSets,
		sample: &[u8],
		length_size: usize,
		timestamp: u64,
	) -> Result<Self, Error> {
		let (payload, keyframe) = annex_b(parameters, sample, length_size)?;
		Ok(Self {
			timestamp,
			payload,
			keyframe,
		})
	}
}

/// Convert a sample as [`EncodedFrame::from_sample`] does, and report whether it is a keyframe.
pub(crate) fn annex_b(
	parameters: &ParameterSets,
	mut bytes: &[u8],
	length_size: usize,
) -> Result<(Bytes, bool), Error> {
	if !matches!(length_size, 1 | 2 | 4) {
		return Err(Error::Bitstream("invalid NAL length size"));
	}
	let mut picture = None;
	let mut data = Vec::with_capacity(bytes.len());
	// Parameter sets follow a delimiter (H.264 7.4.1.2.3, H.265 7.4.2.4.4).
	let mut headers_at = 0;
	while !bytes.is_empty() {
		let (prefix, rest) = bytes
			.split_at_checked(length_size)
			.ok_or(Error::Bitstream("truncated NAL length"))?;
		let len = prefix.iter().fold(0usize, |n, &b| (n << 8) | usize::from(b));
		let (nal, rest) = rest.split_at_checked(len).ok_or(Error::Bitstream("truncated NAL"))?;
		let kind = kind(parameters.codec, nal)?;
		match kind {
			Kind::Picture {
				keyframe,
				rasl,
				cra,
				bla,
			} => record_picture(parameters.codec, &mut picture, keyframe, rasl, cra, bla)?,
			Kind::Set(_) => return Err(Error::Bitstream("expected out-of-band parameter sets")),
			Kind::Sei | Kind::Delimiter | Kind::End | Kind::Other | Kind::Skip => {}
		}
		if matches!(kind, Kind::Skip) {
			bytes = rest;
			continue;
		}
		let leading = data.len() == headers_at;
		data.extend_from_slice(&[0, 0, 0, 1]);
		data.extend_from_slice(nal);
		if leading && matches!(kind, Kind::Delimiter) {
			headers_at = data.len();
		}
		bytes = rest;
	}
	let keyframe = picture.ok_or(Error::Bitstream("no picture in sample"))?.0;
	if keyframe {
		let mut headers = Vec::new();
		for nal in parameters
			.ordered()?
			.into_iter()
			.chain(parameters.sei.iter().map(Vec::as_slice))
		{
			headers.extend_from_slice(&[0, 0, 0, 1]);
			headers.extend_from_slice(nal);
		}
		data.splice(headers_at..headers_at, headers);
	}
	Ok((data.into(), keyframe))
}
