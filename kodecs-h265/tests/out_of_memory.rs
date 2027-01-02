//! Without memory for what a stream makes the parser or the decoder keep, they say so, and go on as if it hadn't come.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;

use kodecs_h265::{AccessUnit, DecodeError, Decoder, Nalu, ParseError, Parser, Units, au_boundary};

/// Which allocations count. The Rust around the generated core has small ones of its own that abort instead.
#[derive(Clone, Copy, Debug)]
enum Which {
	/// Those of at least this many bytes that hold only bytes, such as the payloads of NAL units and the planes.
	Bytes(usize),
	/// The payload of a particular slice.
	Payload(usize),
	/// Those of at least this many bytes.
	Large(usize),
}

thread_local! {
	/// How many of which allocations to allow before the one that fails.
	static ARMED: Cell<Option<(Which, usize)>> = const { Cell::new(None) };
	/// Whether the decoder released any picture-sized allocation during the operation.
	static RELEASED: Cell<bool> = const { Cell::new(false) };
}

struct Failing;

/// Whether this thread's allocation is the one to fail.
fn fails(layout: Layout) -> bool {
	ARMED.with(|armed| {
		let Some((which, left)) = armed.get() else { return false };
		let counts = match which {
			Which::Bytes(least) => layout.align() == 1 && layout.size() >= least,
			Which::Payload(size) => layout.align() == 1 && layout.size() == size,
			Which::Large(least) => layout.size() >= least,
		};
		if counts {
			armed.set(left.checked_sub(1).map(|left| (which, left)));
		}
		counts && left == 0
	})
}

// SAFETY: Every request is forwarded unchanged to the system allocator or fails with null, which
// `GlobalAlloc` allows. The default `realloc` goes through `alloc`, leaving the old block alone when it fails.
unsafe impl GlobalAlloc for Failing {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		if fails(layout) {
			return std::ptr::null_mut();
		}
		// SAFETY: The caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		if layout.size() >= LARGE {
			RELEASED.set(true);
		}
		// SAFETY: The pointer and layout came from System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Failing = Failing;

/// Runs `call` with its allocation number `skip` failing, returning whether it had one.
fn failing<T>(which: Which, skip: usize, call: impl FnOnce() -> T) -> (T, bool) {
	ARMED.with(|armed| armed.set(Some((which, skip))));
	let result = call();
	(result, ARMED.with(Cell::take).is_none())
}

const MAX_BYTES: usize = 1 << 20;
const STREAM: &[u8] = include_bytes!("data/main_64x64_bframes_10f.h265");

/// The access units of the stream.
fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
	let (mut all, mut has_slice) = (vec![Vec::new()], false);
	let mut units = Units::new(stream);
	while let Some(nalu) = units.next(MAX_BYTES).unwrap() {
		let (starts, is_slice) = au_boundary(nalu.data()).unwrap();
		if starts && has_slice {
			all.push(Vec::new());
			has_slice = false;
		}
		has_slice |= is_slice;
		let last = all.last_mut().unwrap();
		last.extend([0, 0, 1]);
		last.extend(nalu.data());
	}
	all
}

/// PPSs that wait for an SPS all keep waiting if there is no memory for one of them, and are read once the SPS comes again.
#[test]
fn an_sps_takes_all_its_waiting_ppss_or_none() {
	let find = |wanted| {
		let mut units = Units::new(STREAM);
		loop {
			let nalu = units.next(MAX_BYTES).unwrap().unwrap();
			if nalu.kind() == wanted {
				return nalu;
			}
		}
	};
	let (sps, pps, slice) = (find(33), find(34), find(20));
	// The same of id 15, whose code is a byte longer than that of 0.
	assert_eq!(pps.data()[2] >> 7, 1);
	let other = [&[0x44, 1, 0x08, pps.data()[2] & 0x7f], &pps.data()[3..]].concat();
	let other = Nalu::new(&other, MAX_BYTES).unwrap();

	let mut expected = Parser::new(MAX_BYTES);
	expected.parse_sps(&sps).unwrap();
	expected.parse_pps(&pps).unwrap();
	expected.parse_pps(&other).unwrap();
	let header = expected.parse_slice(&slice).unwrap();

	let mut failures = 0;
	loop {
		let mut parser = Parser::new(MAX_BYTES);
		parser.parse_pps(&pps).unwrap();
		parser.parse_pps(&other).unwrap();
		let (result, failed) = failing(Which::Bytes(1), failures, || parser.parse_sps(&sps));
		if failed {
			assert_eq!(result, Err(ParseError::OutOfMemory), "allocation {failures}");
			assert!(parser.sps(0).is_none());
			assert!(
				parser.pps(0).is_none() && parser.pps(15).is_none(),
				"allocation {failures}"
			);
			assert_eq!(parser.parse_slice(&slice), Err(ParseError::MissingSps(0)));
			failures += 1;
			parser.parse_sps(&sps).unwrap();
		}
		assert_eq!((parser.pps(0), parser.pps(15)), (expected.pps(0), expected.pps(15)));
		assert_eq!(parser.parse_slice(&slice).as_ref(), Ok(&header));
		if !failed {
			break;
		}
	}
	// Those of the SPS, and at least one of each PPS.
	assert!(failures >= 3, "{failures}");
}

/// The samples of the pictures that are ready, by their tags.
fn receive(decoder: &mut Decoder, pictures: &mut BTreeMap<u64, Vec<u8>>) {
	while let Some(picture) = decoder.next_picture() {
		let planes = picture.planes();
		let samples = [planes.y, planes.cb, planes.cr]
			.iter()
			.flat_map(|plane| plane.rows())
			.flatten()
			.copied()
			.collect();
		assert_eq!(
			pictures.insert(picture.tag(), samples),
			None,
			"a picture came out twice"
		);
	}
}

/// A picture there was no memory for is lost, and the stream decodes from the next IRAP picture as if nothing had happened.
#[test]
fn decoder_loses_the_picture() {
	let units = access_units(STREAM);
	let count = units.len() as u64;
	let mut expected = BTreeMap::new();
	let mut decoder = Decoder::new();
	for (tag, unit) in (0..).zip(&units) {
		assert_eq!(decoder.decode_access_unit(unit, tag).unwrap().lost, None);
	}
	decoder.flush();
	receive(&mut decoder, &mut expected);
	assert_eq!(expected.len(), units.len());

	// The IDR picture with its parameter sets, and one that refers to it.
	for (at, which) in [
		(0, Which::Bytes(SETS)),
		(0, Which::Large(LARGE)),
		(3, Which::Bytes(SETS)),
		(3, Which::Large(LARGE)),
	] {
		for skip in 0.. {
			let mut decoder = Decoder::new();
			let mut pictures = BTreeMap::new();
			for (tag, unit) in (0..).zip(&units[..at]) {
				assert_eq!(decoder.decode_access_unit(unit, tag).unwrap().lost, None);
			}
			let (result, failed) = failing(which, skip, || decoder.decode_access_unit(&units[at], at as u64));
			if !failed {
				assert_eq!(result.unwrap().lost, None);
				assert!(skip > 0, "{at}, {which:?} fails nothing");
				break;
			}
			let wanted = DecodeError::Parse(ParseError::OutOfMemory);
			match result {
				Ok(AccessUnit {
					picture: true, lost, ..
				}) => assert_eq!(lost, Some(wanted), "{at}, {which:?}, {skip}"),
				result => assert_eq!(result, Err(wanted), "{at}, {which:?}, {skip}"),
			}
			for (tag, unit) in (count..).zip(&units) {
				assert_eq!(decoder.decode_access_unit(unit, tag).unwrap().lost, None);
			}
			decoder.flush();
			receive(&mut decoder, &mut pictures);
			let again = pictures.split_off(&count);
			assert!(again.values().eq(expected.values()), "{at}, {which:?}, {skip}");
			// The pictures before it, and not the one without memory.
			assert!(
				pictures.iter().eq(expected.range(..at as u64)),
				"{at}, {which:?}, {skip}"
			);
		}
	}
}

/// Over each reference picture set, which the Rust around the core allocates.
const SETS: usize = 33;
/// Over the parameter sets and the reference lists, which the Rust around the core allocates.
const LARGE: usize = 1 << 14;

/// Lose POC 16 at allocation. POC 24 must still have both references, and must
/// unwrap to 24 (rather than 8) to find them at deltas -16 and -24.
#[test]
fn allocation_failure_preserves_references_but_advances_poc() {
	// The first three slices of weightp, with new headers. Set log2_max_pic_order_cnt_lsb_minus4
	// to 0 in the SPS. Keep the original PPS, IDR and CABAC payloads.
	let bytes = include_bytes!("data/main_64x64_weightp_8f.h265");
	let mut units = Units::new(bytes);
	let mut next = || units.next(MAX_BYTES).unwrap().unwrap().data();
	let _vps = next();
	let _sps = next();
	let pps = next();
	let _sei = next();
	let idr = next();
	let intra = &next()[7..];
	let inter = &next()[17..];
	let sps: &[u8] = &[
		0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x1e, 0xa0, 0x20, 0x81, 5, 0xe5, 0x64, 0x92, 0x4c,
		0xaf, 1, 0x68, 8, 0, 0, 3, 0, 8, 0, 0, 3, 0, 0xf0, 0x40,
	];
	let start: &[u8] = &[0, 0, 1];
	let zero = [start, sps, start, pps, start, idr].concat();
	let eight = [start, &[2, 1, 0xdc, 0x14, 0x47, 0x84, 0x30], intra].concat();
	// This picture's RPS would drop both 0 and 8.
	let lost = [start, &[2, 1, 0xd8, 0x17, 0xe1, 0x0c], intra].concat();
	let last = [
		start,
		&[
			2, 1, 0xd4, 0x1c, 0x21, 0x11, 0xf5, 0x33, 0xa0, 0x17, 0xc0, 0x5f, 4, 8, 0x10, 0x26, 0x10, 0xc0,
		],
		inter,
	]
	.concat();
	// A damaged payload after a valid header also advances POC. Its RPS
	// retains both 0 and 8, at deltas -16 and -8.
	let damaged = [
		start,
		&[
			2, 1, 0xd0, 0x1c, 0x44, 0x47, 0xd4, 0xce, 0x80, 0x5f, 1, 0x7c, 0x10, 0x20, 0x40, 0x98, 0x43,
		],
		inter,
		&[0, 0, 3, 4],
	]
	.concat();
	for oom in [true, false] {
		let mut decoder = Decoder::new();
		assert_eq!(decoder.decode_access_unit(&zero, 0).unwrap().lost, None);
		assert_eq!(decoder.decode_access_unit(&eight, 8).unwrap().lost, None);
		if oom {
			let (result, failed) = failing(Which::Large(LARGE), 0, || decoder.decode_access_unit(&lost, 16));
			assert!(failed);
			assert_eq!(result.unwrap().lost, Some(DecodeError::Parse(ParseError::OutOfMemory)));
		} else {
			assert_eq!(
				decoder.decode_access_unit(&damaged, 16).unwrap().lost,
				Some(DecodeError::Parse(ParseError::Invalid(
					"emulation_prevention_three_byte"
				)))
			);
		}
		assert_eq!(decoder.decode_access_unit(&last, 24).unwrap().lost, None);
		decoder.flush();
		let tags: Vec<_> = std::iter::from_fn(|| decoder.next_picture().map(|p| p.tag())).collect();
		assert_eq!(tags, [0, 8, 24]);
	}
}

/// Repeatedly decode into a released frame. Neither its planes nor the decoder's
/// other picture-sized allocations should be requested again.
#[test]
fn a_warm_decoder_needs_no_picture_sized_allocations() {
	let units = access_units(STREAM);
	let mut decoder = Decoder::new();
	for _ in 0..2 {
		for (tag, unit) in (0..).zip(&units) {
			assert_eq!(decoder.decode_access_unit(unit, tag).unwrap().lost, None);
			while decoder.next_picture().is_some() {}
		}
	}
	for (tag, unit) in (0..).zip(&units) {
		let (result, failed) = failing(Which::Large(LARGE), 0, || decoder.decode_access_unit(unit, tag));
		assert!(!failed, "picture {tag}");
		assert_eq!(result.unwrap().lost, None);
		while decoder.next_picture().is_some() {}
	}
}

/// A stream change must not require enough memory for both grids at once.
#[test]
fn flush_trims_spares_and_a_resize_releases_the_old_grid_before_allocating() {
	let units = access_units(STREAM);
	let mut decoder = Decoder::new();
	for (tag, unit) in (0..).zip(&units) {
		assert_eq!(decoder.decode_access_unit(unit, tag).unwrap().lost, None);
		while decoder.next_picture().is_some() {}
	}
	RELEASED.set(false);
	decoder.flush();
	while decoder.next_picture().is_some() {}
	assert!(RELEASED.get(), "flush kept all the frames alive");

	let resized = access_units(include_bytes!("data/main_200x130_wpp_slices_5f.h265"));
	RELEASED.set(false);
	let (result, failed) = failing(Which::Large(LARGE), 0, || decoder.decode_access_unit(&resized[0], 10));
	assert!(failed);
	assert_eq!(result.unwrap().lost, Some(DecodeError::Parse(ParseError::OutOfMemory)));
	assert!(RELEASED.get(), "the incompatible grid survived OOM");
	assert_eq!(decoder.decode_access_unit(&resized[0], 11).unwrap().lost, None);
	decoder.flush();
	let output = decoder.next_picture().unwrap();
	assert_eq!((output.tag(), output.width(), output.height()), (11, 200, 130));
	assert!(decoder.next_picture().is_none());
}

/// C.5.2.2 would drop pictures 0 and 2 for picture 6. Losing its second segment
/// to OOM must still let picture 1 predict from them and picture 3.
#[test]
fn later_segment_oom_preserves_references() {
	let units = access_units(include_bytes!("data/main_200x130_wpp_slices_5f.h265"));
	let mut lost = Vec::new();
	let mut segments = Units::new(&units[1]);
	let mut lengths = Vec::new();
	while let Some(segment) = segments.next(MAX_BYTES).unwrap() {
		if segment.is_slice() {
			let mut bytes = segment.data().to_vec();
			// Change slice_pic_order_cnt_lsb from 3 to 6 in both independent
			// segments while retaining their single reference at delta -3.
			if lengths.is_empty() {
				bytes[3] ^= (3 ^ 6) << 3;
			} else {
				bytes[4] ^= (3 ^ 6) << 5;
			}
			lengths.push(bytes.len());
			lost.extend([0, 0, 1]);
			lost.extend(bytes);
		}
	}
	assert_eq!(lengths.len(), 2);
	assert!(lengths[1] > lengths[0]);
	let mut decoder = Decoder::new();
	for (tag, unit) in [0, 3, 2].into_iter().zip(&units) {
		assert_eq!(decoder.decode_access_unit(unit, tag).unwrap().lost, None);
	}
	// Fail only a copy of the second segment's payload.
	let (result, failed) = failing(Which::Payload(lengths[1]), 0, || decoder.decode_access_unit(&lost, 6));
	assert!(failed);
	assert_eq!(result.unwrap().lost, Some(DecodeError::Parse(ParseError::OutOfMemory)));
	assert_eq!(decoder.decode_access_unit(&units[3], 1).unwrap().lost, None);
	decoder.flush();
	let tags: Vec<_> = std::iter::from_fn(|| decoder.next_picture().map(|p| p.tag())).collect();
	assert_eq!(tags, [0, 1, 2, 3]);
}

/// A transient OOM while parsing a repeated or replacement VPS/SPS/PPS must leave the previously
/// stored parameter sets intact.
#[test]
fn oom_on_repeated_parameter_sets_preserves_stored_sets() {
	let find = |wanted| {
		let mut units = Units::new(STREAM);
		loop {
			let nalu = units.next(MAX_BYTES).unwrap().unwrap();
			if nalu.kind() == wanted {
				return nalu;
			}
		}
	};
	let (vps, sps, pps, slice) = (find(32), find(33), find(34), find(20));
	let mut parser = Parser::new(MAX_BYTES);
	assert_eq!(parser.parse_vps(&vps), Ok(0));
	assert_eq!(parser.parse_sps(&sps), Ok(0));
	assert_eq!(parser.parse_pps(&pps), Ok(0));
	let expected_vps = parser.vps(0).unwrap();
	let expected_sps = parser.sps(0).unwrap();
	let expected_pps = parser.pps(0).unwrap();

	type ParseFn = fn(&mut Parser, &Nalu<'_>) -> Result<u8, ParseError>;
	let checks: [(&str, ParseFn, &Nalu<'_>); 3] = [
		("vps", Parser::parse_vps, &vps),
		("sps", Parser::parse_sps, &sps),
		("pps", Parser::parse_pps, &pps),
	];
	for (name, call, nalu) in checks {
		let (result, failed) = failing(Which::Bytes(1), 0, || call(&mut parser, nalu));
		assert!(failed, "{name} should attempt an allocation");
		assert_eq!(result, Err(ParseError::OutOfMemory), "{name}");
		assert_eq!(parser.vps(0).as_deref(), Some(&*expected_vps), "{name}");
		assert_eq!(parser.sps(0).as_deref(), Some(&*expected_sps), "{name}");
		assert_eq!(parser.pps(0).as_deref(), Some(&*expected_pps), "{name}");
		assert!(parser.parse_slice(&slice).is_ok(), "{name}");
	}
}
