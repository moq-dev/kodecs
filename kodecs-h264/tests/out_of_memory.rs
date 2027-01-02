//! Every allocation of the generated core that fails comes back as `Error::OutOfMemory`, leaving the
//! output, the parser and the encoder as if the call hadn't been made, and the decoder able to go on.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use kodecs_h264::encode::{Config, FrameControl, LongTermSlot, Profile as Coding, Rate};
use kodecs_h264::{
	Decoder, Encoder, Error, Level, Matrix, NaluHeader, NaluType, Parser, PicOrderCnt, PlaneRef, PpsBuilder, Profile,
	SliceHeaderBuilder, SliceType, Sps, SpsBuilder, Unit, Yuv420, decode, split_annex_b, unescape, unescape_prefix,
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

/// Runs `call`, returning how many allocations it made.
fn allocations<T>(call: impl FnOnce() -> T) -> (T, usize) {
	ARMED.with(|armed| armed.set(Some((0, usize::MAX))));
	let result = call();
	let (_, left) = ARMED.with(Cell::take).expect("no allocation fails");
	(result, usize::MAX - left)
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

/// An SPS and a PPS whose copies each allocate, as NAL units without their start codes.
fn heavy(sps_id: u8, pps_id: u8) -> (Vec<u8>, Vec<u8>) {
	let cycle = PicOrderCnt::Cycle {
		delta_always_zero: true,
		offset_for_non_ref_pic: 0,
		offset_for_top_to_bottom_field: 0,
		offset_for_ref_frame: vec![1, 2, 3],
	};
	let sps = sps().id(sps_id).pic_order_cnt(cycle).build().unwrap();
	let mut pps = PpsBuilder::new(&sps).id(pps_id).build().unwrap();
	pps.transform_8x8_mode = true;
	pps.scaling = Some(Matrix {
		lists_4x4: vec![16; 96],
		lists_8x8: vec![16; 128],
	});
	let (mut seq, mut pic) = (Vec::new(), Vec::new());
	sps.write(3, &mut seq).unwrap();
	pps.write(3, &mut pic).unwrap();
	(seq.split_off(4), pic.split_off(4))
}

/// The address of each set the parser lends, by kind and id.
fn lent(parser: &Parser) -> Vec<Option<usize>> {
	let sps = (0..32).map(|id| parser.sps(id).map(|it| Arc::as_ptr(it) as usize));
	let pps = (0..=255).map(|id| parser.pps(id).map(|it| Arc::as_ptr(it) as usize));
	sps.chain(pps).collect()
}

/// A damaged unit copies none of the sets stored before it, keeps its own error, and takes out at most the one it names.
#[test]
fn a_damaged_unit_leaves_the_other_sets_alone() {
	let mut full = Parser::new(1 << 20);
	for id in 0..32 {
		full.parse(&heavy(id, 0).0).unwrap();
	}
	for id in 0..=255 {
		full.parse(&heavy(id % 32, id).1).unwrap();
	}
	let before = lent(&full);
	assert!(before.iter().all(Option::is_some));

	// Each with the place in `before` of the set it names, if any.
	let (seq, pic) = heavy(0, 0);
	let units: [(&[u8], Option<usize>); 8] = [
		(&[], None),
		(&[0x80], None),
		(&[0xff], None),
		(&[0x67], None),
		(&[0x68], None),
		(&[0x65, 0x80], None),
		(&seq[..6], Some(0)),
		(&pic[..3], Some(32)),
	];
	type Parse = fn(&mut Parser, &[u8]) -> Result<(), Error>;
	let entries: [Parse; 2] = [
		|parser, unit| parser.parse(unit).map(|_| ()),
		|parser, unit| parser.next(&mut &[&[0, 0, 1], unit].concat()[..]).map(|_| ()),
	];
	for (unit, evicts) in units {
		for (entry, parse) in entries.iter().enumerate() {
			// Annex B skips an empty unit.
			if unit.is_empty() && entry == 1 {
				continue;
			}
			let (expected, needed) = allocations(|| parse(&mut Parser::new(1 << 20), unit));
			assert!(expected.is_err() && expected != Err(Error::OutOfMemory), "{unit:x?}");
			let mut parser = full.clone();
			let (result, made) = allocations(|| parse(&mut parser, unit));
			assert_eq!(result.is_err(), expected.is_err(), "{unit:x?}");
			assert_ne!(result, Err(Error::OutOfMemory), "{unit:x?}");
			// A PPS whose SPS is there is read further, but never by the number of sets.
			assert!(
				made <= needed + 2,
				"{unit:x?} made {made} allocations, and {needed} with no set stored"
			);
			let mut after = before.clone();
			if let Some(at) = evicts {
				after[at] = None;
			}
			assert_eq!(lent(&parser), after, "{unit:x?}");

			// With no memory past what the unit itself needs, its error is the same.
			let mut parser = full.clone();
			let (again, failed) = failing(1, made, || parse(&mut parser, unit));
			assert_eq!((again, failed), (result, false), "{unit:x?}");
		}
	}
}

/// An SPS with no memory for the PPSs it changes takes out the one of its id alone, wherever memory runs out, and
/// sending it again restores all.
#[test]
fn a_failed_sps_keeps_the_other_sets() {
	let mut full = Parser::new(1 << 20);
	let units = [heavy(0, 0), heavy(0, 1), heavy(1, 2)];
	for (seq, pic) in &units {
		full.parse(seq).unwrap();
		full.parse(pic).unwrap();
	}
	let before = lent(&full);
	let again = &units[0].0;
	let (result, made) = allocations(|| full.clone().parse(again).map(|_| ()));
	result.unwrap();
	let (_, cloned) = allocations(|| full.clone());
	// The last is the `Arc` of the SPS, which the standard library gives no way to refuse.
	let made = made - cloned - 1;
	assert!(made > 4);
	for skip in 0..made {
		let mut parser = full.clone();
		let (result, failed) = failing(1, skip, || parser.parse(again).map(|_| ()));
		assert_eq!((result, failed), (Err(Error::OutOfMemory), true), "{skip}");
		let mut after = before.clone();
		after[0] = None;
		assert_eq!(lent(&parser), after, "{skip}");
		parser.parse(again).unwrap();
		assert_eq!(lent(&parser)[1..], before[1..], "{skip}");
		assert_eq!(parser.sps(0), full.sps(0));
	}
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
	// Only a bitrate has High adapt each macroblock's QP to its activity.
	if profile == Coding::High {
		config.adaptive_quantization = true;
		config.rate = Rate::Constant {
			bitrate: 150_000.try_into().unwrap(),
		};
	}
	config
}

/// A frame there was no memory for changes nothing: the same or another frame then codes as if it had
/// never been tried.
#[test]
fn encoder_retries_a_failed_frame() {
	let slot = LongTermSlot::new(0).unwrap();
	for profile in [Coding::ConstrainedBaseline, Coding::Main, Coding::High] {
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
	for profile in [Coding::ConstrainedBaseline, Coding::Main, Coding::High] {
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

/// A multi-threaded encoder handles OOM at every fallible allocation — during `Encoder::new`,
/// during lazy pool initialization on frame 0, and during steady-state multi-threaded frames —
/// leaving output and encoder state unchanged so retrying produces a bit-identical stream.
#[test]
fn multithreaded_encoder_retries_a_failed_frame() {
	const MT_WIDTH: usize = 128;
	const MT_HEIGHT: usize = 64;
	// Under every plane, source buffer, and wavefront `Grid<Coded>` (4864 B at 8x4 MBs), over
	// stdlib `Box`/`Arc` headers in the Rust shell.
	const POOL_ALLOC: usize = PICTURE;

	let luma_mt = |n: usize| -> Vec<u8> {
		(0..MT_WIDTH * MT_HEIGHT)
			.map(|at| {
				let (x, y) = (at % MT_WIDTH + n, at / MT_WIDTH);
				((x * 5) ^ (y * 3)) as u8
			})
			.collect()
	};
	let mt_config = |profile: Coding| {
		let mut cfg = Config::new(MT_WIDTH as u32, MT_HEIGHT as u32, (30, 1));
		cfg.max_num_ref_frames = 4;
		cfg.profile = profile;
		cfg.threads = std::num::NonZeroUsize::new(4).unwrap();
		if profile == Coding::High {
			cfg.adaptive_quantization = true;
			cfg.rate = Rate::Constant {
				bitrate: 300_000.try_into().unwrap(),
			};
		}
		cfg
	};
	let encode_mt = |encoder: &mut Encoder, n: usize, control: FrameControl, out: &mut Vec<u8>| -> Result<(), Error> {
		let (y, c) = (luma_mt(n), [128u8; MT_WIDTH * MT_HEIGHT / 4]);
		let half = PlaneRef {
			data: &c,
			stride: MT_WIDTH / 2,
			width: MT_WIDTH / 2,
			height: MT_HEIGHT / 2,
		};
		let frame = Yuv420 {
			y: PlaneRef {
				data: &y,
				stride: MT_WIDTH,
				width: MT_WIDTH,
				height: MT_HEIGHT,
			},
			cb: half,
			cr: half,
		};
		encoder.encode_control(frame, control, out).map(|_| ())
	};

	let slot = LongTermSlot::new(0).unwrap();
	for profile in [Coding::ConstrainedBaseline, Coding::Main, Coding::High] {
		// Fail allocations during Encoder::new with threads = 4.
		for skip in 0..6 {
			let (result, failed) = failing(PLANE, skip, || Encoder::new(mt_config(profile)).err());
			assert_eq!(
				(result, failed),
				(Some(Error::OutOfMemory), true),
				"mt new {profile:?}, {skip}"
			);
		}

		// Fail every fallible allocation >= POOL_ALLOC on frame 0 (lazy pool init) and frames 1..3.
		for failed_frame in 0..3 {
			let mut failures = 0usize;
			for skip in 0.. {
				let mut encoders = [(); 2].map(|()| Encoder::new(mt_config(profile)).unwrap());
				let mut streams = [Vec::new(), Vec::new()];
				let mut hit = false;
				for n in 0..6 {
					let marked = encoders[1].long_term(slot);
					if n == failed_frame {
						let tried = if n == 0 {
							FrameControl::Normal
						} else {
							marked.map_or(FrameControl::Keyframe, FrameControl::Recover)
						};
						let before = streams[0].clone();
						let before_tag = encoders[0].reconstruction().tag();
						let (y, c) = (luma_mt(n), [128u8; MT_WIDTH * MT_HEIGHT / 4]);
						let half = PlaneRef {
							data: &c,
							stride: MT_WIDTH / 2,
							width: MT_WIDTH / 2,
							height: MT_HEIGHT / 2,
						};
						let frame = Yuv420 {
							y: PlaneRef {
								data: &y,
								stride: MT_WIDTH,
								width: MT_WIDTH,
								height: MT_HEIGHT,
							},
							cb: half,
							cr: half,
						};
						let (result, failed) = failing(POOL_ALLOC, skip, || {
							encoders[0].encode_control(frame, tried, &mut streams[0])
						});
						if !failed {
							result.unwrap();
							break;
						}
						hit = true;
						failures += 1;
						assert_eq!(
							result.unwrap_err(),
							Error::OutOfMemory,
							"mt {profile:?} frame {n}, {skip}"
						);
						assert_eq!(streams[0], before);
						assert_eq!(encoders[0].reconstruction().tag(), before_tag);
					}
					let control = match n {
						1 => FrameControl::MarkLongTerm(slot),
						4 => FrameControl::Recover(marked.expect("marked")),
						_ => FrameControl::Normal,
					};
					for (encoder, stream) in encoders.iter_mut().zip(&mut streams) {
						encode_mt(encoder, n, control, stream).unwrap();
					}
				}
				if !hit {
					break;
				}
				assert_eq!(streams[0], streams[1], "mt {profile:?} frame {failed_frame}, {skip}");
			}
			assert!(failures > 0, "mt {profile:?} frame {failed_frame} hit no allocations");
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

/// Memory that runs out for a unit after the picture's slices fails the access unit: nothing tells what the unit held.
#[test]
fn decoder_reports_a_trailing_unit_it_had_no_memory_for() {
	let mut encoder = Encoder::new(config(Coding::Main)).unwrap();
	let units = [FrameControl::Normal, FrameControl::Normal, FrameControl::Keyframe].map(|control| {
		let mut out = Vec::new();
		encode(&mut encoder, 0, control, &mut out).unwrap();
		out
	});
	// The stream's own parameter sets, its slice, and the SEI message of a recovery point.
	let mut rest = &units[0][..];
	let mut nals = Vec::new();
	while let Some(nal) = split_annex_b(&mut rest, units[0].len()).unwrap() {
		nals.push(nal);
	}
	let of = |type_| *nals.iter().find(|nal| NaluType::new(nal[0]) == type_).unwrap();
	// Each with how many of its first and last allocations end the process instead, as the standard library's do: a
	// slice's receiver and first bytes, and the `Arc` of an SPS.
	let trailing: [(&[u8], usize, usize); 4] = [
		(of(NaluType::Sps), 0, 1),
		(of(NaluType::Pps), 0, 0),
		(&[6, 6, 1, 0x80, 0x80], 0, 0),
		(of(NaluType::SliceIdr), 2, 0),
	];
	let start = [0, 0, 0, 1];
	for (extra, first, last) in trailing {
		let type_ = NaluType::new(extra[0]);
		let unit = [&units[0][..], &start, extra].concat();
		let mut decoder = Decoder::new();
		let (_, before) = allocations(|| decoder.decode_access_unit(&units[0], 0).map(|_| ()));
		let mut decoder = Decoder::new();
		let (_, total) = allocations(|| decoder.decode_access_unit(&unit, 0).map(|_| ()));
		let mut reported = 0;
		for skip in before + first..total - last {
			let mut decoder = Decoder::new();
			let (result, failed) = failing(1, skip, || decoder.decode_access_unit(&unit, 0).map(|_| ()));
			assert!(failed, "{type_:?}, {skip}");
			match result {
				Err(decode::Error::Stream(Error::OutOfMemory)) => reported += 1,
				// Its header came through, which refuses it whatever the rest holds.
				Err(decode::Error::Stream(Error::SecondPicture)) if type_ == NaluType::SliceIdr => {}
				other => panic!("{type_:?}, {skip}: {other:?}"),
			}
			// The picture was complete, what may need the lost unit is refused, and a keyframe recovers.
			assert_eq!(
				decoder.next_picture().map(|picture| picture.tag()),
				Some(0),
				"{type_:?}"
			);
			let next = decoder.decode_access_unit(&units[1], 1).unwrap();
			let why = match type_ {
				NaluType::Sps | NaluType::Pps => Error::Missing,
				_ => Error::Reference,
			};
			assert_eq!(next.lost, Some(why), "{type_:?}");
			assert_eq!(
				decoder.decode_access_unit(&units[2], 2).unwrap().lost,
				None,
				"{type_:?}"
			);
			assert_eq!(
				decoder.next_picture().map(|picture| picture.tag()),
				Some(2),
				"{type_:?}"
			);
		}
		assert!(reported > 0, "{type_:?}");
	}
}
