//! Splitting an Annex B stream into access units (7.4.1.2.3 and 7.4.1.2.4), so every decoder
//! is fed, and timed on, the same units.

use std::ops::Range;

use kodecs_h264::{NaluHeader, NaluType, Parser, PicOrderCnt, SliceHeader, Sps, Unit, split_annex_b};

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

/// Splits `stream` into access units.
///
/// A NAL unit that fails to parse, but for the SVC, MVC, and 3D-AVC extension slices kodecs-h264's
/// decoder skips, is an error when `strict`; otherwise it joins the access unit
/// before it, as a decoder fed a corrupt stream would see it, and a stream in which no slice
/// parses is one access unit, so a decoder is still fed every byte.
pub fn access_units(stream: &[u8], strict: bool) -> Result<AccessUnits> {
	// Each SPS's level then bounds the units after it.
	let mut parser = Parser::new(stream.len());
	let mut units = Vec::new();
	let mut start = 0;
	// The first slice of the current access unit's primary picture, once it has one.
	let mut picture: Option<First> = None;
	// The output size of that picture.
	let mut size = None;
	// The first unit since that picture's last slice that opens the next access unit if the next
	// primary slice starts another picture (7.4.1.2.3).
	let mut next = None;
	let close = |units: &mut Vec<AccessUnit>, start: &mut usize, at: usize, size: Option<_>| {
		units.push(AccessUnit {
			range: *start..at,
			size,
		});
		*start = at;
	};

	for (begin, nal) in nal_units(stream) {
		let kind = NaluType::new(nal[0] & 0x1f);
		if picture.is_some() {
			match kind {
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

		let (nal, header, sps) = match parser.parse(nal) {
			Ok(Unit::Slice { nal, header, sps, .. }) => (nal, header, sps),
			Ok(_) => continue,
			// The SVC, MVC, and 3D-AVC extension slices, which kodecs-h264's decoder skips to
			// decode the base layer.
			Err(kodecs_h264::Error::Unsupported) if matches!(kind, NaluType::SliceExt | NaluType::SliceDepth) => {
				continue;
			}
			Err(err) if strict => return Err(err.into()),
			Err(_) => continue,
		};
		// A redundant picture's slices belong to the primary one's access unit.
		if header.redundant_pic_cnt != 0 {
			next = None;
			continue;
		}
		let this = First::new(nal, &header, &sps);
		match &picture {
			Some(first) if first.differs(&this) => {
				let at = next.take().unwrap_or(begin);
				close(&mut units, &mut start, at, size.take());
			}
			Some(_) => {
				next = None;
				continue;
			}
			None => {}
		}
		picture = Some(this);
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

	/// The base layer of an SVC stream splits as the AVC stream alone, in strict mode too: a
	/// prefix unit before each of a picture's slices keeps the picture whole, and its extension
	/// slices stay in its access unit.
	#[test]
	fn layered() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let plain = access_units(&stream, true).unwrap();
		// Each unit's offset in the layered stream, by its offset in this one.
		let mut moved = std::collections::HashMap::new();
		let mut layered = Vec::new();
		for (begin, nal) in nal_units(&stream) {
			moved.insert(begin, layered.len());
			let kind = NaluType::new(nal[0] & 0x1f);
			// A slice twice, the copy standing in for a second slice of its picture.
			let copies = if matches!(kind, NaluType::Slice | NaluType::SliceIdr) {
				2
			} else {
				1
			};
			for _ in 0..copies {
				if copies == 2 {
					// A prefix unit: its header, the SVC extension, and a stop bit.
					layered.extend_from_slice(&[0, 0, 0, 1, 0x6e, 0xc0, 0x80, 0x07, 0x80]);
				}
				layered.extend_from_slice(&[0, 0, 0, 1]);
				layered.extend_from_slice(nal);
			}
			match kind {
				// A subset SPS's header and a byte.
				NaluType::Sps => layered.extend_from_slice(&[0, 0, 0, 1, 0x6f, 0x80]),
				// An SVC extension slice's header, its extension, and a byte.
				_ if copies == 2 => layered.extend_from_slice(&[0, 0, 0, 1, 0x74, 0xc0, 0x80, 0x07, 0x80]),
				_ => {}
			}
		}
		let units = access_units(&layered, true).unwrap();
		let starts: Vec<_> = units.0.iter().map(|unit| unit.range.start).collect();
		let want: Vec<_> = plain.0.iter().map(|unit| moved[&unit.range.start]).collect();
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
