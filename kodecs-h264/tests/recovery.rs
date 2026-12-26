//! After a loss the decoder returns only pictures that match the undamaged decode exactly, and
//! returns every one of them from the next IDR picture or recovery point on.
//!
//! Both files are 40 frames of FFmpeg's `testsrc2` from x264, in four groups with B pictures.
//! `open_gop` references some of those, and starts every group but the first at a recovery point,
//! whose leading B pictures refer across it. `closed_gop` starts each at an IDR picture. `built`
//! covers what x264 doesn't write.

use kodecs_h264::{Decoder, Error, NaluHeader, NaluType, split_annex_b};

#[path = "recovery/built.rs"]
mod built;

const OPEN: &str = "open_gop_64x64_40f.h264";
const CLOSED: &str = "closed_gop_64x64_40f.h264";

/// A picture's tag, the index of its NAL unit, and its samples.
type Decoded = (u64, Vec<u8>);

fn stream(name: &str) -> Vec<Vec<u8>> {
	let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
	split(&std::fs::read(format!("{dir}/tests/data/{name}")).unwrap())
}

fn split(data: &[u8]) -> Vec<Vec<u8>> {
	let mut rest = data;
	let mut nals = Vec::new();
	while let Some(nal) = split_annex_b(&mut rest, data.len()).unwrap() {
		nals.push(nal.to_vec());
	}
	nals
}

fn header(nal: &[u8]) -> NaluHeader {
	NaluHeader {
		ref_idc: (nal[0] >> 5) & 3,
		type_: NaluType::new(nal[0]),
	}
}

fn slice(nal: &[u8]) -> bool {
	matches!(header(nal).type_, NaluType::Slice | NaluType::SliceIdr)
}

/// The index of each picture decoding can start at: an IDR picture's, or that of the picture after
/// a recovery point SEI message with a `recovery_frame_cnt` of 0, whose first bit is then set.
fn starts(nals: &[Vec<u8>]) -> Vec<usize> {
	(0..nals.len())
		.filter(|&i| {
			let recovery = i > 0 && nals[i - 1].starts_with(&[6, 6, 1]) && nals[i - 1][3] & 0x80 != 0;
			header(&nals[i]).type_ == NaluType::SliceIdr || slice(&nals[i]) && recovery
		})
		.collect()
}

/// The pictures out in order, and each unit's error.
fn decode<'a>(nals: impl Iterator<Item = (usize, &'a [u8])>) -> (Vec<Decoded>, Vec<(usize, Error)>) {
	let mut decoder = Decoder::new();
	let (mut pictures, mut errors) = (Vec::new(), Vec::new());
	let mut drain = |decoder: &mut Decoder| {
		while let Some(picture) = decoder.next_picture() {
			let mut samples = Vec::new();
			for plane in [0, 1, 2].map(|index| picture.plane(index)) {
				for row in plane.data.chunks(plane.stride) {
					samples.extend_from_slice(&row[..plane.width]);
				}
			}
			pictures.push((picture.tag(), samples));
		}
	};
	for (i, nal) in nals {
		if let Err(err) = decoder.unit(i as u64).finish_with(nal) {
			errors.push((i, err));
		}
		drain(&mut decoder);
	}
	decoder.flush().unwrap();
	drain(&mut decoder);
	(pictures, errors)
}

fn all(nals: &[Vec<u8>]) -> impl Iterator<Item = (usize, &[u8])> {
	nals.iter().map(Vec::as_slice).enumerate()
}

/// The undamaged stream's pictures.
fn reference(nals: &[Vec<u8>]) -> Vec<Decoded> {
	let (pictures, errors) = decode(all(nals));
	assert_eq!(errors, []);
	pictures
}

/// Checks `got` against the `whole` stream's pictures: each must match one, in the same order, and
/// everything from the picture `start` on in output order must be there, or all but the picture
/// `lost` when nothing refers to it.
fn check(got: &[Decoded], whole: &[Decoded], start: Option<usize>, context: &str) {
	let mut rest = whole.iter();
	for (tag, samples) in got {
		let (_, expected) = rest
			.find(|(other, _)| other == tag)
			.unwrap_or_else(|| panic!("{context}: picture {tag} is out of order"));
		assert!(samples == expected, "{context}: picture {tag} is damaged");
	}
	if let Some(start) = start {
		let from = whole.iter().position(|(tag, _)| *tag == start as u64).unwrap();
		let expected: Vec<u64> = whole[from..].iter().map(|(tag, _)| *tag).collect();
		let tags: Vec<u64> = got.iter().map(|(tag, _)| *tag).collect();
		assert!(
			tags.ends_with(&expected),
			"{context}: {tags:?} lacks some of {expected:?}"
		);
	}
}

/// Loses each picture of `nals` in turn, dropped or cut short.
fn lose_each(name: &str, nals: &[Vec<u8>]) {
	let whole = reference(nals);
	let starts = starts(nals);
	for lost in (0..nals.len()).filter(|&i| slice(&nals[i])) {
		let next = starts.iter().copied().find(|&start| start > lost);
		for keep in [0, nals[lost].len() / 2] {
			let context = format!("{name} with {keep} bytes of picture {lost}");
			let cut = all(nals)
				.map(|(i, nal)| if i == lost { (i, &nal[..keep]) } else { (i, nal) })
				.filter(|(_, nal)| !nal.is_empty());
			let (got, errors) = decode(cut);
			check(&got, &whole, next, &context);
			if header(&nals[lost]).ref_idc == 0 {
				assert_eq!(got.len(), whole.len() - 1, "{context}: only it is lost");
			} else if slice(nals.get(lost + 1).map_or(&[0], Vec::as_slice)) {
				// The next picture, unless it starts a group, needs it or hides behind one that does.
				assert!(errors.contains(&(lost + 1, Error::Reference)), "{context}: {errors:?}");
			}
		}
	}
}

#[test]
fn open_gop_loses_each_picture() {
	lose_each("the open GOP stream", &stream(OPEN));
}

#[test]
fn closed_gop_loses_each_picture() {
	lose_each("the closed GOP stream", &stream(CLOSED));
}

/// A stream joined at any group returns every picture from its key picture on in output order,
/// and refuses exactly the leading pictures before it.
#[test]
fn joins_at_each_group() {
	for name in [OPEN, CLOSED] {
		let nals = stream(name);
		let whole = reference(&nals);
		let starts = starts(&nals);
		assert_eq!(starts.len(), 4, "{name} has four groups");
		for &start in &starts {
			let (got, errors) = decode(all(&nals).filter(|&(i, nal)| !slice(nal) || i >= start));
			let from = whole.iter().position(|(tag, _)| *tag == start as u64).unwrap();
			assert!(got == whole[from..], "{name} joined at {start}");
			let leading: Vec<(usize, Error)> = (start..nals.len())
				.filter(|&i| whole[..from].iter().any(|(tag, _)| *tag == i as u64))
				.map(|i| (i, Error::Reference))
				.collect();
			assert_eq!(errors, leading, "{name} joined at {start}");
			assert_eq!(leading.is_empty(), name == CLOSED || start == starts[0]);
		}
	}
}

/// Without its SEI messages an open GOP stream starts only at its IDR picture.
#[test]
fn joins_only_at_recovery_points() {
	let nals = stream(OPEN);
	let second = starts(&nals)[1];
	let joined = all(&nals).filter(|&(i, nal)| header(nal).type_ != NaluType::Sei && (!slice(nal) || i >= second));
	let (got, errors) = decode(joined);
	assert!(got.is_empty());
	assert!(errors.iter().all(|&(_, err)| err == Error::Reference));
}

/// Flushing ends the sequence, so pictures from it cannot be used to decode a later non-IDR
/// picture. A fresh IDR picture starts the retained parameter sets again.
#[test]
fn flush_forgets_references_and_order() {
	let nals = stream(CLOSED);
	let idr = starts(&nals)[0];
	let next = starts(&nals)[1];
	let first_reference = (idr + 1..next)
		.find(|&i| slice(&nals[i]) && header(&nals[i]).ref_idc != 0)
		.unwrap();
	let next_picture = (first_reference + 1..next).find(|&i| slice(&nals[i])).unwrap();

	let mut decoder = Decoder::new();
	for (i, nal) in nals[..=first_reference].iter().enumerate() {
		decoder.unit(i as u64).finish_with(nal).unwrap();
	}
	decoder.flush().unwrap();
	while decoder.next_picture().is_some() {}

	assert_eq!(decoder.unit(0).finish_with(&nals[next_picture]), Err(Error::Reference));
	assert!(decoder.unit(1).finish_with(&nals[idr]).is_ok());
}
