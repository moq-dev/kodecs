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
	/// Those of at least this many bytes.
	Large(usize),
}

thread_local! {
	/// How many of which allocations to allow before the one that fails.
	static ARMED: Cell<Option<(Which, usize)>> = const { Cell::new(None) };
}

struct Failing;

/// Whether this thread's allocation is the one to fail.
fn fails(layout: Layout) -> bool {
	ARMED.with(|armed| {
		let Some((which, left)) = armed.get() else { return false };
		let counts = match which {
			Which::Bytes(least) => layout.align() == 1 && layout.size() >= least,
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
fn access_units() -> Vec<Vec<u8>> {
	let (mut all, mut has_slice) = (vec![Vec::new()], false);
	let mut units = Units::new(STREAM);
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
	let units = access_units();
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
