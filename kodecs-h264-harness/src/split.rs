//! Splitting an Annex B stream into access units (7.4.1.2.3 and 7.4.1.2.4), so every decoder
//! is fed, and timed on, the same units.

use std::ops::Range;

use kodecs_h264::{NaluType, Parser, PicOrderCnt, SliceHeader, Unit, split_annex_b};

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
/// A NAL unit that fails to parse is an error when `strict`; otherwise it joins the access unit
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

	for (begin, nal) in nal_units(stream) {
		let kind = NaluType::new(nal[0] & 0x1f);
		// Parameter sets, delimiters, SEI, and types 14..=18 come before a picture's slices, so
		// after one they open the next access unit (7.4.1.2.3).
		let opens = matches!(
			kind,
			NaluType::Sps | NaluType::Pps | NaluType::AuDelimiter | NaluType::Sei
		) || (14..=18).contains(&kind.value());
		if opens && picture.take().is_some() {
			units.push(AccessUnit {
				range: start..begin,
				size: size.take(),
			});
			start = begin;
		}

		let header = match parser.parse(nal) {
			Ok(Unit::Slice(header)) => header,
			Ok(_) => continue,
			Err(err) if strict => return Err(err.into()),
			Err(_) => continue,
		};
		// A redundant picture's slices belong to the primary one's access unit.
		if header.redundant_pic_cnt != 0 {
			continue;
		}
		let this = First::new(&header, nal[0] & 0x60 != 0, kind == NaluType::SliceIdr);
		match &picture {
			Some(first) if first.differs(&this, &parser) => {
				units.push(AccessUnit {
					range: start..begin,
					size: size.take(),
				});
				start = begin;
			}
			Some(_) => continue,
			None => {}
		}
		picture = Some(this);
		size = parser
			.pps(header.pps_id)
			.and_then(|pps| parser.sps(pps.sps_id))
			.map(|sps| {
				let (mut width, mut height) = (16 * sps.width_mbs, 16 * sps.height_mbs);
				if let Some(crop) = sps.crop {
					width -= crop.left + crop.right;
					height -= crop.top + crop.bottom;
				}
				(width as usize, height as usize)
			});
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

/// What 7.4.1.2.4 compares between the first slice of a primary picture and a later one. The
/// parser refuses field pictures, so the field flags never differ.
struct First {
	frame_num: u32,
	pps_id: u8,
	reference: bool,
	pic_order_cnt_lsb: u32,
	delta_pic_order_cnt_bottom: i32,
	delta_pic_order_cnt: [i32; 2],
	idr: bool,
	idr_pic_id: Option<u32>,
}

impl First {
	fn new(header: &SliceHeader, reference: bool, idr: bool) -> Self {
		Self {
			frame_num: header.frame_num,
			pps_id: header.pps_id,
			reference,
			pic_order_cnt_lsb: header.pic_order_cnt_lsb,
			delta_pic_order_cnt_bottom: header.delta_pic_order_cnt_bottom,
			delta_pic_order_cnt: header.delta_pic_order_cnt,
			idr,
			idr_pic_id: header.idr_pic_id,
		}
	}

	/// Whether `next` starts a new primary picture.
	fn differs(&self, next: &Self, parser: &Parser) -> bool {
		let poc = parser
			.pps(next.pps_id)
			.and_then(|pps| parser.sps(pps.sps_id))
			.map(|sps| &sps.pic_order_cnt);
		self.frame_num != next.frame_num
			|| self.pps_id != next.pps_id
			|| self.reference != next.reference
			|| (matches!(poc, Some(PicOrderCnt::Lsb { .. }))
				&& (self.pic_order_cnt_lsb != next.pic_order_cnt_lsb
					|| self.delta_pic_order_cnt_bottom != next.delta_pic_order_cnt_bottom))
			|| (matches!(poc, Some(PicOrderCnt::Cycle { .. })) && self.delta_pic_order_cnt != next.delta_pic_order_cnt)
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
