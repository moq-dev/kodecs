//! Splitting an Annex B stream into access units (7.4.1.2.3 and 7.4.1.2.4), so every decoder
//! is fed, and timed on, the same units.

use std::ops::Range;

use kodecs_h264::{Nalu, NaluHeader, NaluType, Parser, PicOrderCnt, SliceHeader, Sps, Unit, split_annex_b, unescape};

use crate::Result;

/// One access unit of an Annex B stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
	/// Its bytes in the stream, from its first NAL unit's start code to the next unit's.
	pub range: Range<usize>,
	/// The width and height its picture is output at, as its SPS crops it (7.4.2.1.1), unless
	/// no slice header in it parsed.
	pub size: Option<(usize, usize)>,
}

/// An Annex B stream's access units, in decode order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnits(pub Vec<AccessUnit>);

impl AccessUnits {
	/// Each access unit's bytes.
	pub fn iter<'a>(&'a self, stream: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
		self.0.iter().map(|unit| &stream[unit.range.clone()])
	}
}

/// Each nonempty NAL unit of `stream`, after the offset of its start code (with the zero byte of
/// the four-byte form).
pub(crate) fn nal_units(stream: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
	let mut rest = stream;
	std::iter::from_fn(move || {
		loop {
			// No unit outgrows the stream, so this budget refuses none.
			let nal = split_annex_b(&mut rest, stream.len()).ok()??;
			if nal.is_empty() {
				continue;
			}
			let offset = nal.as_ptr() as usize - stream.as_ptr() as usize;
			let begin = offset - 3 - usize::from(offset >= 4 && stream[offset - 4] == 0);
			return Some((begin, nal));
		}
	})
}

/// The largest SVC, MVC, or 3D-AVC unit kodecs-h264's decoder skips: its private
/// `MAX_NAL_BYTES`, level 6.2's MaxCPB at cpbBrNalFactor 1200 (Table A-1, A.3.1).
const MAX_EXTENSION_BYTES: usize = 800_000 * 1200 / 8;

/// Splits `stream` into access units.
///
/// A NAL unit that fails to parse is an error when `strict`; otherwise it joins the access unit
/// before it, as a decoder fed a corrupt stream would see it, and a stream in which no slice
/// parses is one access unit, so a decoder is still fed every byte. The SVC, MVC, and 3D-AVC
/// units kodecs-h264's decoder skips are checked as it checks them, and stay in their access
/// unit.
pub fn access_units(stream: &[u8], strict: bool) -> Result<AccessUnits> {
	// Each SPS's level then bounds the units after it.
	let mut parser = Parser::new(stream.len());
	let mut units = Vec::new();
	let mut start = 0;
	// The first slice of the current access unit's primary picture, once it has one.
	let mut picture: Option<First> = None;
	// Whether that picture has had its slice at macroblock 0.
	let mut started = false;
	// The output size of that picture.
	let mut size = None;
	// The first unit since that picture's last slice that opens the next access unit if the next
	// primary slice starts another picture (7.4.1.2.3).
	let mut next = None;
	// The end of sequence or stream unit just seen, after which an access unit starts.
	let mut ended = None;
	let close = |units: &mut Vec<AccessUnit>, start: &mut usize, at: usize, size: Option<_>| {
		units.push(AccessUnit {
			range: *start..at,
			size,
		});
		*start = at;
	};

	for (begin, nal) in nal_units(stream) {
		let kind = NaluType::new(nal[0] & 0x1f);
		match ended.take() {
			// An end of stream may follow an end of sequence in its access unit (7.4.1.2.3).
			Some(NaluType::SeqEnd) if kind == NaluType::StreamEnd => {}
			Some(_) => {
				picture = None;
				next = None;
				close(&mut units, &mut start, begin, size.take());
			}
			None => {}
		}
		if picture.is_some() {
			match kind {
				// The last units of an access unit (7.4.1.2.3).
				NaluType::SeqEnd | NaluType::StreamEnd => ended = Some(kind),
				// Only the first units of an access unit, so after a picture's slices they open
				// the next.
				NaluType::AuDelimiter | NaluType::Sei => {
					picture = None;
					let at = next.take().unwrap_or(begin);
					close(&mut units, &mut start, at, size.take());
				}
				// Parameter sets and types 14..=18 may also come between one picture's slices,
				// as an SVC prefix unit comes before each.
				_ if matches!(kind, NaluType::Sps | NaluType::Pps) || (14..=18).contains(&kind.value()) => {
					next.get_or_insert(begin);
				}
				_ => {}
			}
		}

		// The SVC, MVC, and 3D-AVC units kodecs-h264's decoder skips to decode the base layer,
		// bounded as it bounds them rather than by the base layer's level.
		let parsed = if matches!(
			kind,
			NaluType::PrefixUnit | NaluType::SubsetSps | NaluType::DepthSps | NaluType::SliceExt | NaluType::SliceDepth
		) {
			Nalu::new(nal, MAX_EXTENSION_BYTES)
				.and_then(|unit| unescape(unit.payload, MAX_EXTENSION_BYTES))
				.map(|_| Unit::Other(kind))
		} else {
			parser.parse(nal)
		};
		let (nal, header, sps) = match parsed {
			Ok(Unit::Slice { nal, header, sps, .. }) => (nal, header, sps),
			Ok(_) => continue,
			Err(err) if strict => return Err(err.into()),
			Err(_) => continue,
		};
		// A redundant picture's slices belong to the primary one's access unit.
		if header.redundant_pic_cnt != 0 {
			next = None;
			continue;
		}
		let this = First::new(nal, &header, &sps);
		// A primary picture has one slice starting at macroblock 0, even where arbitrary slice
		// order sends it after the others, so a second one starts the next picture, as when an
		// IDR repeats the last one's identity after a splice or loss (7.4.1.2.4 detects only a
		// change).
		let zero = header.first_mb_in_slice == 0;
		match &picture {
			Some(first) if (zero && started) || first.differs(&this) => {
				let at = next.take().unwrap_or(begin);
				close(&mut units, &mut start, at, size.take());
			}
			Some(_) => {
				started |= zero;
				next = None;
				continue;
			}
			None => {}
		}
		picture = Some(this);
		started = zero;
		let (mut width, mut height) = (16 * sps.width_mbs, 16 * sps.height_mbs);
		if let Some(crop) = sps.crop {
			width -= crop.left + crop.right;
			height -= crop.top + crop.bottom;
		}
		size = Some((width as usize, height as usize));
	}

	if picture.is_some() {
		units.push(AccessUnit {
			range: start..stream.len(),
			size,
		});
	} else if let Some(last) = units.last_mut() {
		// Trailing NAL units with no picture after them stay with the last one.
		last.range.end = stream.len();
	} else if !strict && !stream.is_empty() {
		units.push(AccessUnit {
			range: 0..stream.len(),
			size: None,
		});
	}
	Ok(AccessUnits(units))
}

/// What 7.4.1.2.4 compares between the first slice of a primary picture and a later one.
struct First {
	frame_num: u32,
	pps_id: u8,
	field_pic: bool,
	bottom_field: bool,
	reference: bool,
	/// `pic_order_cnt_type` of the slice's SPS, which picks the POC fields compared.
	pic_order_cnt_type: u8,
	pic_order_cnt_lsb: u32,
	delta_pic_order_cnt_bottom: i32,
	delta_pic_order_cnt: [i32; 2],
	idr: bool,
	idr_pic_id: Option<u32>,
}

impl First {
	fn new(nal: NaluHeader, header: &SliceHeader, sps: &Sps) -> Self {
		Self {
			frame_num: header.frame_num,
			pps_id: header.pps_id,
			field_pic: header.field_pic,
			bottom_field: header.bottom_field,
			reference: nal.ref_idc != 0,
			pic_order_cnt_type: match sps.pic_order_cnt {
				PicOrderCnt::Lsb { .. } => 0,
				PicOrderCnt::Cycle { .. } => 1,
				PicOrderCnt::Decode => 2,
			},
			pic_order_cnt_lsb: header.pic_order_cnt_lsb,
			delta_pic_order_cnt_bottom: header.delta_pic_order_cnt_bottom,
			delta_pic_order_cnt: header.delta_pic_order_cnt,
			idr: nal.type_ == NaluType::SliceIdr,
			idr_pic_id: header.idr_pic_id,
		}
	}

	/// Whether `next` starts a new primary picture.
	fn differs(&self, next: &Self) -> bool {
		self.frame_num != next.frame_num
			|| self.pps_id != next.pps_id
			|| self.field_pic != next.field_pic
			|| (self.field_pic && next.field_pic && self.bottom_field != next.bottom_field)
			|| self.reference != next.reference
			|| (self.pic_order_cnt_type == 0
				&& next.pic_order_cnt_type == 0
				&& (self.pic_order_cnt_lsb != next.pic_order_cnt_lsb
					|| self.delta_pic_order_cnt_bottom != next.delta_pic_order_cnt_bottom))
			|| (self.pic_order_cnt_type == 1
				&& next.pic_order_cnt_type == 1
				&& self.delta_pic_order_cnt != next.delta_pic_order_cnt)
			|| self.idr != next.idr
			|| (self.idr && next.idr && self.idr_pic_id != next.idr_pic_id)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn fixture(name: &str) -> Vec<u8> {
		std::fs::read(format!(
			"{}/../kodecs-h264/tests/data/{name}",
			env!("CARGO_MANIFEST_DIR")
		))
		.unwrap()
	}

	/// Each fixture splits into one access unit a picture, which together cover the stream.
	#[test]
	fn fixtures() {
		for (name, pictures) in [
			("bframes_64x64_pattern_30f.h264", 30),
			("idr_64x64_blue_2f.h264", 2),
			("main_64x64_yellow_5f.h264", 5),
			("main_poc0_64x64_pattern_5f.h264", 5),
			("seq_100x66_pattern_5f.h264", 5),
			("seq_64x64_pattern_5f.h264", 5),
		] {
			let stream = fixture(name);
			let units = access_units(&stream, true).unwrap();
			assert_eq!(units.0.len(), pictures, "{name}");
			assert_eq!(units.0.first().unwrap().range.start, 0, "{name}");
			assert_eq!(units.0.last().unwrap().range.end, stream.len(), "{name}");
			for pair in units.0.windows(2) {
				assert_eq!(pair[0].range.end, pair[1].range.start, "{name}");
			}
			assert!(units.0.iter().all(|unit| unit.size.is_some()), "{name}");
		}
	}

	/// A broadcast capture's field pairs and MBAFF frames (slice headers only, one slice a
	/// picture) split into one access unit a field or frame, each output at 1920x1080.
	#[test]
	fn fields() {
		let stream = fixture("kyrion_1080i_headers.h264");
		let units = access_units(&stream, true).unwrap();
		// kodecs-h264's own tests count 174 slices: 96 fields and 78 frames.
		assert_eq!(units.0.len(), 174);
		assert!(units.0.iter().all(|unit| unit.size == Some((1920, 1080))));
	}

	/// The base layer of an SVC stream splits as the AVC stream alone, in strict mode too: its
	/// prefix units, subset SPSes, and extension slices stay in their access units, and an
	/// extension slice above the base layer's level is bounded by the decoder's limit instead.
	/// `conformance::layered` checks a prefix unit between one picture's slices.
	#[test]
	fn layered() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let plain = access_units(&stream, true).unwrap();
		// Each unit's offset in the layered stream, by its offset in this one.
		let mut moved = std::collections::HashMap::new();
		let mut layered = Vec::new();
		for (begin, nal) in nal_units(&stream) {
			let kind = NaluType::new(nal[0] & 0x1f);
			let slice = matches!(kind, NaluType::Slice | NaluType::SliceIdr);
			if slice {
				// A prefix unit: its header, the SVC extension, and a stop bit.
				layered.extend_from_slice(&[0, 0, 0, 1, 0x6e, 0xc0, 0x80, 0x07, 0x80]);
			}
			moved.insert(begin, layered.len());
			layered.extend_from_slice(&[0, 0, 0, 1]);
			layered.extend_from_slice(nal);
			match kind {
				// A subset SPS's header and a byte.
				NaluType::Sps => layered.extend_from_slice(&[0, 0, 0, 1, 0x6f, 0x80]),
				// An SVC extension slice's header, its extension, and a megabyte, over level 1's
				// 26,250 bytes.
				_ if slice => {
					layered.extend_from_slice(&[0, 0, 0, 1, 0x74, 0xc0, 0x80, 0x07]);
					layered.resize(layered.len() + (1 << 20), 0x55);
				}
				_ => {}
			}
		}
		let units = access_units(&layered, true).unwrap();
		let starts: Vec<_> = units.0.iter().map(|unit| unit.range.start).collect();
		// An access unit opening with a slice opens with its prefix unit.
		let want: Vec<_> = plain
			.0
			.iter()
			.map(|unit| {
				let at = moved[&unit.range.start];
				if matches!(layered[at + 4] & 0x1f, 1 | 5) {
					at - 9
				} else {
					at
				}
			})
			.collect();
		assert_eq!(starts, want);
		assert_eq!(units.0.last().unwrap().range.end, layered.len());
		assert!(
			units
				.0
				.iter()
				.zip(&plain.0)
				.all(|(unit, plain)| unit.size == plain.size)
		);
	}

	/// A picture has one primary slice at macroblock 0, even where arbitrary slice order sends
	/// it after the others, so an IDR repeating the last one's identity, as after a splice or a
	/// recovery from loss, starts a new access unit in every profile. So does the unit after an
	/// end of sequence, or after the end of stream that may follow one in its access unit.
	#[test]
	fn restarts() {
		// The fixture's SPS, PPS, and first IDR slice, which are Constrained Baseline.
		let fixture = fixture("idr_64x64_blue_2f.h264");
		let mut parser = Parser::new(fixture.len());
		let (nal, header, sps, pps) = nal_units(&fixture)
			.find_map(|(_, nal)| match parser.parse(nal).unwrap() {
				Unit::Slice { nal, header, sps, pps } => Some((nal, header, sps, pps)),
				_ => None,
			})
			.unwrap();
		assert_eq!(sps.constraint_flags & 0xc0, 0xc0);
		// The SPS with constraint_set0_flag and constraint_set1_flag as in `flags`.
		let baseline = |flags: u8| {
			let mut sps = (*sps).clone();
			sps.constraint_flags = sps.constraint_flags & !0xc0 | flags;
			sps
		};
		// Appends the SPS, the PPS, and the IDR slice at each first macroblock, and returns
		// where they start.
		let picture = |stream: &mut Vec<u8>, sps: &Sps, mbs: &[u32]| {
			let at = stream.len();
			sps.write(3, stream).unwrap();
			pps.write(3, stream).unwrap();
			for &mb in mbs {
				let mut header = header.clone();
				header.first_mb_in_slice = mb;
				header.write(nal, sps, &pps, stream).unwrap();
				// Slice data, which the parser requires after the header.
				stream.push(0x80);
			}
			at
		};
		let ranges = |stream: &[u8]| -> Vec<Range<usize>> {
			let units = access_units(stream, true).unwrap();
			units.0.into_iter().map(|unit| unit.range).collect()
		};

		// Constrained Baseline, and Baseline without constraint_set1_flag, which allows
		// arbitrary slice order.
		for flags in [0xc0, 0x80] {
			let sps = baseline(flags);
			for end in [&[][..], &[0, 0, 0, 1, 0x0a], &[0, 0, 0, 1, 0x0a, 0, 0, 0, 1, 0x0b]] {
				let mut stream = Vec::new();
				picture(&mut stream, &sps, &[0]);
				stream.extend_from_slice(end);
				let next = picture(&mut stream, &sps, &[0]);
				assert_eq!(ranges(&stream), [0..next, next..stream.len()], "{flags:#x} {end:?}");
			}
		}
		// A picture whose slice at macroblock 0 comes second stays whole.
		let mut stream = Vec::new();
		picture(&mut stream, &baseline(0x80), &[4, 0, 8]);
		let next = picture(&mut stream, &baseline(0x80), &[0, 4]);
		assert_eq!(ranges(&stream), [0..next, next..stream.len()]);
	}

	/// A stream whose slices never parse is still one access unit when lenient, so a decoder fed
	/// it sees every byte, and an error when strict.
	#[test]
	fn unparsed() {
		// The fixture without its parameter sets, so no slice header can parse.
		let fixture = fixture("idr_64x64_blue_2f.h264");
		let starts: Vec<_> = nal_units(&fixture)
			.map(|(begin, nal)| (begin, NaluType::new(nal[0] & 0x1f)))
			.collect();
		let mut stream = Vec::new();
		for (index, &(begin, kind)) in starts.iter().enumerate() {
			let end = starts.get(index + 1).map_or(fixture.len(), |next| next.0);
			if !matches!(kind, NaluType::Sps | NaluType::Pps) {
				stream.extend_from_slice(&fixture[begin..end]);
			}
		}
		assert!(stream.len() < fixture.len());
		let lenient = access_units(&stream, false).unwrap();
		assert_eq!(
			lenient.0,
			[AccessUnit {
				range: 0..stream.len(),
				size: None,
			}]
		);
		assert!(access_units(&stream, true).is_err());
	}
}
