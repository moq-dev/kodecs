//! Public mir2rs entry points, independent of libva and its pointer width.

use crate::api::*;
use crate::bindings as va;

fn queue() -> Queue {
	Queue {
		pending: 0,
		previous: None,
		count: 0,
		period: 3,
		idrs: 0,
		force: false,
		vbr: true,
		bitrate: 2_000_000,
		fps: 30,
		qp: (24, 51),
		reset: false,
	}
}

#[test]
fn ring_and_pool_histories() {
	// The oldest queued picture reads its predecessor until sync. Follow
	// those reads independently of the ring's reconstruction cursor.
	for depth in 1..=8 {
		let ids = [100, 101, 102, 103, 104, 105, 106, 107, 108];
		let ring = &ids[..=depth];
		let mut q = queue();
		let mut readers = std::collections::VecDeque::new();
		let mut next_key = 0;
		let mut last = None;
		for n in 0..=2 * depth + 3 {
			let syntax = Syntax::Avc(7, (4, 4), (1, 1));
			if readers.len() == depth {
				assert!(prepare(q, ring, syntax).is_none());
				readers.pop_front();
				q.pending -= 1;
			}
			q.force = n == 2 || n == 3;
			let expected_key = n == next_key || q.force;
			if expected_key {
				next_key = n + 3;
			}
			let result = prepare(q, ring, syntax).unwrap();
			let p = result.job;
			assert_eq!(p.key, expected_key);
			assert_eq!(p.input, readers.len());
			assert!(!readers.contains(&Some(p.recon)));
			assert_eq!(p.recon, n % (depth + 1));
			let Parameters::Avc(avc) = result.params else { panic!() };
			assert_eq!(avc.current.surface, ring[p.recon]);
			let reference = if expected_key { None } else { last };
			assert_eq!(
				avc.reference.surface,
				reference.map_or(va::VA_INVALID_ID, |i: usize| ring[i])
			);
			readers.push_back(reference);
			last = Some(p.recon);
			q.pending += 1;
			q.count = p.next;
			q.previous = Some((p.recon, p.count));
			q.idrs = p.idrs;
		}
		let mut free = Vec::new();
		for (id, retired) in (0..=depth).map(|id| (id, false)).chain([(depth + 1, true)]) {
			match pool(free.len(), depth, Pool::Return(retired)) {
				Disposition::Retain => assert!(retired),
				Disposition::Cache => {
					assert!(!retired && free.len() < depth);
					free.push(id);
				}
				Disposition::Destroy => assert!(!retired && free.len() == depth),
				_ => panic!(),
			}
		}
		while !free.is_empty() {
			assert!(matches!(pool(free.len(), depth, Pool::Checkout), Disposition::Reuse));
			free.pop();
		}
		assert!(matches!(pool(0, depth, Pool::Checkout), Disposition::Allocate));
	}
	let lost = [
		Undo {
			key: false,
			reset: true,
		},
		Undo {
			key: true,
			reset: false,
		},
	];
	let one = rollback(1, Some((0, 1)), 3, 2, false, &lost[..1]).unwrap();
	assert_eq!(
		(one.previous, one.count, one.idrs, one.reset),
		(Some((0, 1)), 2, 2, true)
	);
	let two = rollback(2, Some((0, 1)), 3, 2, false, &lost).unwrap();
	assert_eq!((two.previous, two.count, two.idrs, two.reset), (None, 0, 1, true));
}

#[test]
fn avc_reference_order_and_matrices() {
	let seq = AvcSequence {
		mbs: (57, 32),
		order: Order::Cycle(true),
		log_frame: 11,
		level: 31,
		gaps: true,
		amd: true,
		max_refs: 15,
		qp: 26,
		qs: 24,
	};
	let current = Frame {
		present: true,
		number: 3,
		poc: 6,
		reference: true,
		long: false,
		long_index: 0,
		backed: true,
		surface: 30,
		fields: [6, 7],
	};
	let long = Frame {
		number: 0,
		poc: 0,
		long: true,
		long_index: 9,
		surface: 20,
		fields: [0, 1],
		..current
	};
	let gap = Frame {
		number: 1,
		poc: 2,
		backed: false,
		..current
	};
	let short = Frame {
		number: 2,
		poc: 4,
		surface: 21,
		fields: [4, 5],
		..current
	};
	let small: [u8; 96] = std::array::from_fn(|i| i as u8);
	let large: [u8; 128] = std::array::from_fn(|i| i as u8);
	let p = avc_picture(seq, current, 3, &[long, gap, short], &[], &[], &small, &large).unwrap();
	assert_eq!((p.width, p.height, p.qs, p.num_refs, p.used), (56, 31, -2, 16, 2));
	assert_eq!(
		(p.refs[0].surface, p.refs[0].flags),
		(21, va::VA_PICTURE_H264_SHORT_TERM_REFERENCE)
	);
	assert_eq!(
		(p.refs[1].surface, p.refs[1].index, p.refs[1].flags),
		(20, 9, va::VA_PICTURE_H264_LONG_TERM_REFERENCE)
	);
	assert!(
		p.refs[2..]
			.iter()
			.all(|p| p.surface == va::VA_INVALID_ID && p.flags == va::VA_PICTURE_H264_INVALID)
	);
	for (i, index) in [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15]
		.into_iter()
		.enumerate()
	{
		assert_eq!(p.small[5][index], (80 + i) as u8);
	}
	assert_eq!(&p.large[1][..8], &[64, 65, 69, 70, 78, 79, 91, 92]);
	let weight = AvcWeight {
		weight: 128,
		offset: -128,
		chroma: [31, 42],
		delta: [-7, 2],
	};
	let p = avc_slice(
		6,
		12,
		35,
		2,
		(2, 1),
		(21, 26),
		Some((7, 3)),
		&[gap, short],
		&[long],
		&[weight],
		&[weight],
	)
	.unwrap();
	assert_eq!((p.kind, p.delta, p.l1.enabled, p.l0.active), (1, -5, 1, 1));
	assert_eq!(p.l0.refs[0].fields, [2, 2]);
	assert_eq!(p.l1.refs[0].index, 9);
	assert_eq!((p.l0.weight[0], p.l0.offset[0], p.l1.delta[0]), (128, -128, [-7, 2]));
	assert!(avc_slice(0, 1, 65536, 0, (1, 0), (0, 0), None, &[], &[], &[], &[]).is_err());
}

#[test]
fn hevc_dpb_slots_and_prediction() {
	let entries = [
		Reference {
			slot: 16,
			surface: 42,
			poc: 8,
			long: true,
		},
		Reference {
			slot: 3,
			surface: 11,
			poc: 2,
			long: false,
		},
	];
	let p = hevc_picture(19, &entries, &[3], &[], &[16], None, (20, 15), [5; 7], 0, 1).unwrap();
	assert!(p.intra && p.rap && p.idr);
	assert_eq!((p.columns[0], p.rows[0]), (19, 14));
	assert_eq!(
		p.refs[0].flags,
		va::VA_PICTURE_HEVC_RPS_LT_CURR | va::VA_PICTURE_HEVC_LONG_TERM_REFERENCE
	);
	assert_eq!(p.refs[1].flags, va::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE);
	assert!(p.refs[2..].iter().all(|v| v.flags == va::VA_PICTURE_HEVC_INVALID));
	let mut pred = Prediction {
		luma: [0; 15],
		weights: [[0; 2]; 15],
		offsets: [[0; 2]; 15],
		delta: [0; 15],
	};
	pred.luma[0] = -128;
	pred.weights[0] = [-2, 1];
	pred.offsets[0] = [4, 12];
	let slice = |slot, denom| {
		hevc_slice(
			&p.slots,
			p.count,
			&[slot, 16],
			&[16],
			HevcKind::B,
			&pred,
			&pred,
			denom,
			128,
			Some(1),
			300,
			48,
			5,
			2,
		)
	};
	for d in [0, 3, 7] {
		let s = slice(3, d).unwrap();
		assert_eq!(&s.indices[0][..3], &[1, 0, 255]);
		assert_eq!((s.indices[1][0], s.collocated, s.l0.luma[0]), (0, 1, -128));
		for j in 0..2 {
			let weight = (1i32 << d) + i32::from(pred.weights[0][j]);
			let expected = (128 + pred.offsets[0][j] - ((weight * 128) >> d)).clamp(-128, 127);
			assert_eq!(s.l1.chroma[0][j], expected as i8);
		}
	}
	assert!(slice(17, 0).is_err());
	assert!(slice(2, 0).is_err());
	assert!(slice(3, 8).is_err());
}

#[test]
fn encode_parameters_and_obus() {
	let mut q = queue();
	let ids = [23, 42];
	let tools = hevc_tools([va::VA_ATTRIB_NOT_SUPPORTED; 4]).unwrap();
	let job = prepare(q, &ids, Syntax::Hevc(5, tools, (864, 480))).unwrap();
	let Parameters::Hevc(h) = job.params else { panic!() };
	assert_eq!((h.nal, h.slice_type, h.blocks, h.qp_depth), (19, 2, 27 * 15, 1));
	assert_eq!(
		(job.rate.initial, job.rate.hrd, job.rate.window),
		(37, 200_000, crate::encode::RATE_CONTROL_WINDOW_MS)
	);
	q.qp = (32, 255);
	let level = av1_level(640, 480, 30, q.bitrate).unwrap();
	let seq = av1_sequence(640, 480, level, (6, 1, 6), false).unwrap();
	let tools = av1_tools([0, 1, 0x44, 19, 1]).unwrap();
	let syntax = Syntax::Av1(tools, (640, 480), seq.len);
	let Parameters::Av1(key) = prepare(q, &ids, syntax).unwrap().params else {
		panic!()
	};
	assert_eq!((key.q_offset, key.end, key.byte_offset), (43, 92, 3 + seq.len as u32));
	q.previous = Some((0, 0));
	q.count = 1;
	let Parameters::Av1(p) = prepare(q, &ids, syntax).unwrap().params else {
		panic!()
	};
	assert_eq!((p.q_offset, p.end, p.references[0], p.byte_offset), (82, 139, 23, 3));
	assert_eq!(&p.header.bytes[..3], &[0x1a, 0x8f, 0]);
	assert_eq!(plane(usize::MAX, 1, usize::MAX, 1, 1, 1), None);
	assert_eq!(plane(63, 48, 3, 16, 12, 4), Some((12, 4)));
	assert_eq!(plane(51, 48, 3, 12, 12, 4), Some((48, 1)));
	assert_eq!(plane(51, 47, 3, 12, 12, 4), None);
	assert_eq!(plane(50, 48, 3, 12, 12, 4), None);
	assert_eq!(layout(Format::P010, u32::MAX - 1, 2).is_some(), usize::BITS == 64);
	assert_eq!(idle(va::VASurfaceStatus::VASurfaceReady), Some(true));
	assert_eq!(
		idle(va::VASurfaceStatus::VASurfaceReady | va::VASurfaceStatus::VASurfaceRendering),
		None
	);
}

#[test]
fn pixel_layout_and_color_properties() {
	assert_eq!(nv12_size(640, 480), Some((307200, 460800)));
	assert_eq!(nv12_size(640, 481), None);
	assert_eq!(layout(Format::Planar420, 8, 6), Some([(8, 6), (4, 3), (4, 3)]));
	assert_eq!(layout(Format::Yuyv, 3, 2), None);
	let tag = Tag {
		bt709: false,
		full: false,
	};
	let (src, dst) = pipeline(Target::Rgb, Target::Yuv420, None, Some(tag), true).unwrap();
	assert_eq!(
		src.standard as u32,
		va::_VAProcColorStandardType_VAProcColorStandardExplicit
	);
	assert_eq!(
		(src.range, src.matrix, dst.range, dst.matrix, dst.siting),
		(2, 0, 1, 6, 6)
	);
	assert!(pipeline(Target::P010, Target::Rgb, None, None, false).is_none());
	assert_eq!(
		import_path(Format::Nv12, (64, 64), (64, 64), (64, 64), true, None),
		Import::Direct
	);
	assert_eq!(
		import_path(Format::Nv12, (64, 66), (64, 66), (64, 66), true, None),
		Import::Convert
	);
	assert_eq!(
		import_path(Format::P010, (64, 64), (64, 64), (64, 64), false, None),
		Import::Untagged
	);
	let caps = bounds(Codec::Av1, 0x46, 0, (None, None), (None, None)).unwrap();
	assert_eq!(caps.visible, (64, 16));
	assert_eq!(check_size(128, 80, caps), Ok((128, 128)));
	assert!(check_size(4096, 2320, caps).is_err());
	assert_eq!(quantizers(Codec::Avc, Some((52, 52, false))), None);
	assert!(mapping(true, 64, 64, 6144, (64, 64), 6144));
	assert!(!mapping(false, 64, 64, 6144, (64, 64), 6144));
}

#[test]
fn hevc_scaling_matrices_follow_the_diagonal_scan() {
	let ramp = std::array::from_fn(|i| i as u8);
	let mut lists = Scaling {
		small: [std::array::from_fn(|i| i as u8); 6],
		medium: [ramp; 6],
		large: [ramp; 6],
		largest: [ramp; 6],
		dc16: [0; 6],
		dc32: [-7, 0, 0, 247, 0, 0],
	};
	lists.largest[3][14] = 201;
	let iq = hevc_iq(&lists).unwrap();
	assert_eq!(iq.dc32, [1, 255]);
	assert_eq!(iq.dc16, [8; 6]);
	assert_eq!(iq.small[0], [0, 2, 5, 9, 1, 4, 8, 12, 3, 7, 11, 14, 6, 10, 13, 15]);
	assert_eq!(iq.largest[1][4], 201);
	lists.dc16[0] = 248;
	assert!(hevc_iq(&lists).is_none());
}

#[test]
fn retirement_releases_the_shortest_prefix_even_with_aliases() {
	// Unlike the core, try every prefix in order and recompute the
	// union of live references after each simulated synchronization.
	let mut loans = Vec::new();
	for surface in 10..26 {
		let mut pins = [0; 16];
		pins[..4].copy_from_slice(&[surface - 1, surface - 2, surface % 10, surface % 5]);
		loans.push(Loan {
			surface,
			pins,
			count: 4,
		});
	}
	loans.extend_from_within(0..3);
	// All fixture IDs fit in a u32 bit set. The live union at each
	// prefix is independent of the depth being tested.
	let bit = |id: u32| 1u32 << id;
	let mut owned = 0;
	let mut pinned = [0; 32];
	for loan in &loans {
		owned |= bit(loan.surface);
		for &id in &loan.pins[..loan.count] {
			pinned[loan.surface as usize] |= bit(id);
		}
	}
	let mut counts = Vec::new();
	let count = |pins: &[u32]| (pins.iter().fold(0, |union, ids| union | ids) & !owned).count_ones();
	counts.push(count(&pinned));
	for loan in &loans {
		pinned[loan.surface as usize] = 0;
		counts.push(count(&pinned));
	}
	for depth in 1..=8 {
		let expected = counts.iter().position(|&n| n as usize <= depth);
		assert_eq!(retirement(&loans, depth), expected);
	}
	assert_eq!(retirement(&loans, 9), None);
	assert_eq!(retirement(&[], 1), Some(0));
}
