//! Every allocation of the generated core that fails comes back as `Error::OutOfMemory`, leaving the
//! output, the parser and the encoder as if the call hadn't been made, and the decoder able to go on.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use kodecs_h264::encode::{Config, FrameControl, LongTermSlot, Profile as Coding};
use kodecs_h264::{
	Decoder, Encoder, Error, Level, NaluHeader, NaluType, Parser, PicOrderCnt, PlaneRef, PpsBuilder, Profile,
	SliceHeaderBuilder, SliceType, Sps, SpsBuilder, Unit, Yuv420, decode, unescape, unescape_prefix,
};

thread_local! {
	/// The least size that counts, and how many such allocations to allow before the one that fails.
	static ARMED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

struct Failing;

/// Whether this thread's allocation of `size` bytes is the one to fail.
fn fails(size: usize) -> bool {
	ARMED.with(|armed| match armed.get() {
		Some((least, 0)) if size >= least => {
			armed.set(None);
			true
		}
		Some((least, left)) if size >= least => {
			armed.set(Some((least, left - 1)));
			false
		}
		_ => false,
	})
}

// SAFETY: Every request is forwarded unchanged to the system allocator or fails with null, which
// `GlobalAlloc` allows. The default `realloc` goes through `alloc`, leaving the old block alone when it fails.
unsafe impl GlobalAlloc for Failing {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		if fails(layout.size()) {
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

/// Runs `call` with its allocation number `skip` of at least `least` bytes failing, returning whether one did.
fn failing<T>(least: usize, skip: usize, call: impl FnOnce() -> T) -> (T, bool) {
	ARMED.with(|armed| armed.set(Some((least, skip))));
	let result = call();
	(result, ARMED.with(Cell::take).is_none())
}

/// Fails each allocation of `call` in turn until it needs no more, returning how many there were.
fn each<T: std::fmt::Debug>(call: impl Fn() -> Result<T, Error>) -> usize {
	for skip in 0.. {
		let (result, failed) = failing(1, skip, &call);
		if !failed {
			result.unwrap();
			return skip;
		}
		assert_eq!(result.unwrap_err(), Error::OutOfMemory, "allocation {skip}");
	}
	unreachable!()
}

const IDR: NaluHeader = NaluHeader {
	ref_idc: 3,
	type_: NaluType::SliceIdr,
};

fn sps() -> SpsBuilder {
	SpsBuilder::new(Profile::High, Level::L3).resolution(64, 64)
}

#[test]
fn syntax() {
	let sps = sps().build().unwrap();
	let pps = PpsBuilder::new(&sps).build().unwrap();
	let slice = || {
		SliceHeaderBuilder::new(&sps, &pps, SliceType::I)
			.idr_pic_id(0)
			.build(IDR)
	};
	assert!(each(|| self::sps().build()) > 0);
	assert!(each(|| PpsBuilder::new(&sps).build()) > 0);
	assert!(each(slice) > 0);

	let mut raw = Vec::new();
	sps.write(3, &mut raw).unwrap();
	assert!(each(|| Sps::parse(&raw[4..], raw.len())) > 0);
	assert!(each(|| unescape(&raw[4..], raw.len())) > 0);
	let (result, failed) = failing(1, 0, || unescape_prefix(&raw[4..]));
	assert_eq!((result, failed), ((Vec::new(), Err(Error::OutOfMemory)), true));

	let header = slice().unwrap();
	type Write<'a> = &'a dyn Fn(&mut Vec<u8>) -> Result<(), Error>;
	let writes: [Write<'_>; 3] = [&|out| sps.write(3, out), &|out| pps.write(3, out), &|out| {
		header.write(IDR, &sps, &pps, out).map(|_| ())
	}];
	for write in writes {
		let count = each(|| {
			let mut out = Vec::new();
			write(&mut out).inspect_err(|_| assert!(out.is_empty(), "a failed write appends nothing"))
		});
		assert!(count > 1);
	}
}

/// A parameter set there was no memory for replaces the one it repeats, as a damaged one does.
#[test]
fn parser_forgets_a_set_it_had_no_memory_for() {
	let sps = sps().build().unwrap();
	let pps = PpsBuilder::new(&sps).build().unwrap();
	let (mut seq, mut pic) = (Vec::new(), Vec::new());
	sps.write(3, &mut seq).unwrap();
	pps.write(3, &mut pic).unwrap();
	let mut parser = Parser::new(1 << 20);
	parser.parse(&seq[4..]).unwrap();
	parser.parse(&pic[4..]).unwrap();

	let (result, _) = failing(1, 0, || parser.parse(&pic[4..]).map(|_| ()));
	assert_eq!(result, Err(Error::OutOfMemory));
	assert!(parser.pps(0).is_none() && parser.sps(0).is_some());
	parser.parse(&pic[4..]).unwrap();

	let (result, _) = failing(1, 0, || parser.parse(&seq[4..]).map(|_| ()));
	assert_eq!(result, Err(Error::OutOfMemory));
	assert!(parser.sps(0).is_none());
	assert!(matches!(parser.parse(&seq[4..]), Ok(Unit::Sps { .. })));
	assert_eq!(parser.pps(0).map(|it| &**it), Some(&pps));
}

/// A set the parser holds but had no memory to lend again is shared by the slices after it.
#[test]
fn slices_share_a_set_after_a_failed_refresh() {
	let cycle = PicOrderCnt::Cycle {
		delta_always_zero: true,
		offset_for_non_ref_pic: 0,
		offset_for_top_to_bottom_field: 0,
		offset_for_ref_frame: vec![1, 2, 3],
	};
	let sps = sps().pic_order_cnt(cycle).build().unwrap();
	let pps = PpsBuilder::new(&sps).build().unwrap();
	let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::I)
		.idr_pic_id(0)
		.build(IDR);
	let (mut seq, mut pic, mut slice) = (Vec::new(), Vec::new(), Vec::new());
	sps.write(3, &mut seq).unwrap();
	pps.write(3, &mut pic).unwrap();
	header.unwrap().write(IDR, &sps, &pps, &mut slice).unwrap();
	slice.push(0x80);
	let mut missed = 0;
	for skip in 0.. {
		let mut parser = Parser::new(1 << 20);
		parser.parse(&seq[4..]).unwrap();
		parser.parse(&pic[4..]).unwrap();
		// A damaged PPS of another id.
		let (result, failed) = failing(1, skip, || parser.parse(&[0x68, 0x40]).map(|_| ()));
		assert!(result.is_err());
		if !failed {
			break;
		}
		if parser.sps(0).is_none() {
			assert_eq!(result, Err(Error::OutOfMemory));
			missed += 1;
		}
		let mut set = || match parser.parse(&slice[4..]).unwrap() {
			Unit::Slice { sps, .. } => sps,
			other => panic!("a slice, not {other:?}"),
		};
		let (first, second) = (set(), set());
		assert!(Arc::ptr_eq(&first, &second) && *first == sps);
	}
	assert!(missed > 0);
}

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
/// Under the size of each plane, but over what the Rust around the core allocates before them.
const PLANE: usize = 6000;
/// Under the size of a picture's motion vectors too.
const PICTURE: usize = 1500;

/// Frame `n`'s luma, moving and textured.
fn luma(n: usize) -> Vec<u8> {
	(0..WIDTH * HEIGHT)
		.map(|at| {
			let (x, y) = (at % WIDTH + n, at / WIDTH);
			((x * 5) ^ (y * 3)) as u8
		})
		.collect()
}

fn encode(encoder: &mut Encoder, n: usize, control: FrameControl, out: &mut Vec<u8>) -> Result<(), Error> {
	let (luma, chroma) = (luma(n), [128; WIDTH * HEIGHT / 4]);
	let plane = |data, width, height| PlaneRef {
		data,
		stride: width,
		width,
		height,
	};
	let half = plane(&chroma, WIDTH / 2, HEIGHT / 2);
	let frame = Yuv420 {
		y: plane(&luma, WIDTH, HEIGHT),
		cb: half,
		cr: half,
	};
	encoder.encode_control(frame, control, out).map(|_| ())
}

fn config(profile: Coding) -> Config {
	let mut config = Config::new(WIDTH as u32, HEIGHT as u32, (30, 1));
	config.max_num_ref_frames = 4;
	config.profile = profile;
	config
}

/// A frame there was no memory for changes nothing: the same or another frame then codes as if it had
/// never been tried.
#[test]
fn encoder_retries_a_failed_frame() {
	let slot = LongTermSlot::new(0).unwrap();
	for profile in [Coding::ConstrainedBaseline, Coding::Main] {
		for (failed_frame, skip) in (1..4).flat_map(|n| (0..4).map(move |skip| (n, skip))) {
			let mut encoders = [(); 2].map(|()| Encoder::new(config(profile)).unwrap());
			let mut streams = [Vec::new(), Vec::new()];
			for n in 0..8 {
				let marked = encoders[1].long_term(slot);
				if n == failed_frame {
					let tried = marked.map_or(FrameControl::Keyframe, FrameControl::Recover);
					let before = streams[0].clone();
					// The frame's own input is allocated before the call under test.
					let (y, c) = (luma(n), [128; WIDTH * HEIGHT / 4]);
					let half = PlaneRef {
						data: &c,
						stride: WIDTH / 2,
						width: WIDTH / 2,
						height: HEIGHT / 2,
					};
					let y = PlaneRef {
						data: &y,
						stride: WIDTH,
						width: WIDTH,
						height: HEIGHT,
					};
					let frame = Yuv420 { y, cb: half, cr: half };
					let (result, _) = failing(PICTURE, skip, || {
						encoders[0].encode_control(frame, tried, &mut streams[0])
					});
					assert_eq!(result.unwrap_err(), Error::OutOfMemory, "{profile:?} frame {n}, {skip}");
					assert_eq!(streams[0], before);
					assert_eq!(encoders[0].reconstruction().tag(), n as u64 - 1);
				}
				let control = match n {
					1 => FrameControl::MarkLongTerm(slot),
					5 => FrameControl::Recover(marked.expect("marked")),
					_ => FrameControl::Normal,
				};
				for (encoder, stream) in encoders.iter_mut().zip(&mut streams) {
					encode(encoder, n, control, stream).unwrap();
				}
			}
			assert_eq!(streams[0], streams[1], "{profile:?} frame {failed_frame}, {skip}");
		}
	}
}

#[test]
fn encoder_starts_without_memory() {
	for profile in [Coding::ConstrainedBaseline, Coding::Main] {
		for skip in 0..6 {
			let (result, failed) = failing(PLANE, skip, || Encoder::new(config(profile)).err());
			assert_eq!(
				(result, failed),
				(Some(Error::OutOfMemory), true),
				"{profile:?}, {skip}"
			);
		}
	}
}

/// A picture there was no memory for is reported lost, and the next IDR picture decodes.
#[test]
fn decoder_loses_the_picture() {
	let mut encoder = Encoder::new(config(Coding::Main)).unwrap();
	let units = [0, 1, 2, 3].map(|n| {
		let mut out = Vec::new();
		let control = if n == 2 {
			FrameControl::Keyframe
		} else {
			FrameControl::Normal
		};
		encode(&mut encoder, n, control, &mut out).unwrap();
		out
	});
	for skip in 0..4 {
		let mut decoder = Decoder::new();
		let (lost, failed) = failing(PICTURE, skip, || decoder.decode_access_unit(&units[0], 0).unwrap().lost);
		assert_eq!((lost, failed), (Some(Error::OutOfMemory), true), "{skip}");
		assert!(decoder.next_picture().is_none());
		assert_eq!(
			decoder.decode_access_unit(&units[1], 1).unwrap().lost,
			Some(Error::Reference)
		);
		for n in [2, 3] {
			assert_eq!(decoder.decode_access_unit(&units[n], n as u64).unwrap().lost, None);
			assert_eq!(decoder.next_picture().map(|picture| picture.tag()), Some(n as u64));
		}
	}

	// A damaged SEI message costs nothing, but one there was no memory for might have held a recovery point.
	let mut decoder = Decoder::new();
	let unit = [&[0, 0, 0, 1, 6, 5, 1, 0, 0x80], &units[0][..]].concat();
	let (result, failed) = failing(1, 0, || decoder.decode_access_unit(&unit, 0).map(|_| ()));
	assert_eq!((result, failed), (Err(decode::Error::Stream(Error::OutOfMemory)), true));
}
