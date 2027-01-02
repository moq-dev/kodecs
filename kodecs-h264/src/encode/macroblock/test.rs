use super::*;
use crate::decode::mc::each_vectors;
use crate::rng::Rng;

/// Every macroblock's samples are the frame's, or past it those of its last column and row.
#[test]
fn sources_repeat_the_edges() {
	let mut rng = Rng::new(11);
	for (width, height) in [(16, 16), (2, 2), (48, 34), (62, 32), (36, 20)] {
		let planes = [0, 1, 1].map(|shift| {
			let (width, height) = (width >> shift, height >> shift);
			let stride = width + rng.below(9) as usize;
			let data: Vec<u8> = (0..stride * (height - 1) + width).map(|_| rng.next() as u8).collect();
			(data, stride, width, height)
		});
		let frame = planes.each_ref().map(|&(ref data, stride, width, height)| PlaneRef {
			data,
			stride,
			width,
			height,
		});
		let [y, cb, cr] = frame;
		let planes = Yuv420 { y, cb, cr };
		let src = Source::new(planes, (width, height)).unwrap();
		for (index, (plane, size)) in frame.iter().zip([16usize, 8, 8]).enumerate() {
			for y in 0..plane.height.next_multiple_of(size) {
				for x in 0..plane.width.next_multiple_of(size) {
					let want = plane.data[y.min(plane.height - 1) * plane.stride + x.min(plane.width - 1)];
					assert_eq!(src.block(index, x, y).data[0], want, "({x}, {y}) of plane {index}");
					// From its macroblock's corner too.
					let corner = src.block(index, x / size * size, y / size * size);
					assert_eq!(corner.data[y % size * corner.stride + x % size], want);
				}
			}
		}
		assert_eq!(Source::new(planes, (width + 2, height)).err(), Some(Error::Range));
	}
}

/// Clamped chroma matches 8-262, 8-263 and 8-266 from anywhere, even far past every edge, and writes
/// nothing past the block.
#[test]
fn chroma_repeats_the_edges() {
	each_vectors(|vectors| {
		let mut rng = Rng::new(12);
		for n in 0..4000 {
			let [stride, height] = [0; 2].map(|_| 1 + rng.below(24) as usize);
			let src: Vec<u8> = (0..stride * height).map(|_| rng.next() as u8).collect();
			let far = [16, 64, 1 << 31][n % 3];
			let [x, y] = [0; 2].map(|_| (rng.below(2 * far) as i64 - far as i64) as i32);
			let [w, h] = [0; 2].map(|_| 2usize << rng.below(3));
			let [across, down] = [0; 2].map(|_| rng.below(8) as u8);
			let mut dst = [7; 80];
			let done = crate::api::chroma_clamped(&mut dst, 10, &src, stride, height, x, y, [w, h], across, down);
			assert!(done);
			let sample = |i: usize, j: usize| {
				let clip = |at: i32, more: usize, size: usize| {
					(i64::from(at) + more as i64).clamp(0, size as i64 - 1) as usize
				};
				u32::from(src[clip(y, j, height) * stride + clip(x, i, stride)])
			};
			let (fx, fy) = (u32::from(across), u32::from(down));
			for (at, &got) in dst.iter().enumerate() {
				let (i, j) = (at % 10, at / 10);
				let want = if i < w && j < h {
					let upper = (8 - fx) * sample(i, j) + fx * sample(i + 1, j);
					let lower = (8 - fx) * sample(i, j + 1) + fx * sample(i + 1, j + 1);
					(((8 - fy) * upper + fy * lower + 32) >> 6) as u8
				} else {
					7
				};
				assert_eq!(got, want, "{vectors:?}: {w}x{h} at ({x}, {y}) of {stride}x{height}");
			}
		}
	});
}

/// A reference, block or fraction that isn't all there is refused, and nothing written.
#[test]
fn chroma_refuses_missing_samples() {
	let run = |src: usize, dst: usize, size: [usize; 2], across: u8| {
		let mut dst = vec![7; dst];
		let done = crate::api::chroma_clamped(&mut dst, 8, &vec![0; src], 16, 12, 1, 1, size, across, 0);
		assert!(done || dst.iter().all(|&v| v == 7));
		done
	};
	assert!(run(16 * 12, 64, [8, 8], 7));
	assert!(!run(16 * 12 - 1, 64, [8, 8], 7));
	assert!(!run(16 * 12, 63, [8, 8], 7));
	assert!(!run(16 * 12, 64, [16, 8], 7));
	assert!(!run(16 * 12, 64, [3, 8], 7));
	assert!(!run(16 * 12, 64, [8, 8], 8));
}

/// A frame's QPs fall by what its flat macroblocks lack in activity, at most 6, and never rise or pass 0. A drawn
/// frame's stay.
#[test]
fn flat_macroblocks_take_lower_qps() {
	let (width, height) = (160, 32);
	let mut rng = Rng::new(3);
	let mut noise = |spread: &dyn Fn(usize) -> u64| -> Vec<u8> {
		(0..width * height)
			.map(|at| (128 - spread(at % width / 16) / 2 + rng.below(spread(at % width / 16))) as u8)
			.collect()
	};
	let chroma = vec![128; width * height / 4];
	let qps = |luma: &[u8], qp: u8| {
		let plane = |data, shift: usize| PlaneRef {
			data,
			stride: width >> shift,
			width: width >> shift,
			height: height >> shift,
		};
		let planes = Yuv420 {
			y: plane(luma, 0),
			cb: plane(&chroma, 1),
			cr: plane(&chroma, 1),
		};
		let mut source = Source::new(planes, (width, height)).unwrap();
		source.adapt((width / 16, height / 16)).unwrap();
		if source.rendered {
			assert!(source.lower.is_empty());
		}
		(0..width * height / 256)
			.map(|n| qp.saturating_sub(source.lower.get(n).copied().unwrap_or(0)))
			.collect::<Vec<_>>()
	};

	assert!(qps(&noise(&|_| 40), 30).iter().all(|&qp| qp == 30));
	assert!(qps(&vec![90; width * height], 30).iter().all(|&qp| qp == 30));

	let mixed = noise(&|column| if column == 0 { 5 } else { 250 });
	for qp in [0, 2, 30, 50] {
		let got = qps(&mixed, qp);
		assert_eq!(got.len(), 20);
		for (at, &got) in got.iter().enumerate() {
			if at % 10 == 0 {
				assert!(got < qp || qp == 0, "{got} at QP {qp}");
				assert!(got >= qp.saturating_sub(6));
			} else {
				assert_eq!(got, qp);
			}
		}
	}
}

/// The decoder gives back what the 8x8 transform and quantizer code, to within what rounding a coefficient may
/// lose: up to all but `1 / rounding` of a step. It holds at every QP on every set of vectors, which agree.
#[test]
fn eighths_round_trip() {
	let mut want: Vec<Option<[[i32; 16]; 4]>> = Vec::new();
	each_vectors(|vectors| {
		let mut rng = Rng::new(17);
		let mut all = Vec::new();
		for n in 0..52 * 24 {
			let (qp, rounding) = (n % 52, if n % 2 == 0 { 3 } else { 12 });
			let kind = rng.below(3);
			let mut src = [0u8; 64];
			let mut pred = [0u8; 64];
			for (src, pred) in src.iter_mut().zip(&mut pred) {
				*pred = rng.next() as u8;
				*src = match kind {
					0 => rng.next() as u8,
					1 => pred.saturating_add(rng.below(12) as u8),
					_ => 255 * u8::from(*pred < 128),
				};
			}
			let block = |data| Block { data, stride: 8 };
			let levels = high::quantize8(block(&src), block(&pred), &Quant::new(qp, true, rounding));
			let mut out = pred;
			if let Some(levels) = &levels {
				assert!(levels.as_flattened().iter().any(|&level| level != 0));
				crate::api::add_block8(*levels, [16; 64], qp, &mut out, 8).unwrap();
			}
			let error: f64 = src
				.iter()
				.zip(&out)
				.map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
				.sum();
			let step = ((f64::from(qp) - 4.0) / 6.0).exp2();
			// Both transforms round too, by under a level a sample between them.
			let most = 8.0 * (step * (1.0 - 1.0 / f64::from(rounding)) + 1.0);
			assert!(
				error.sqrt() <= most,
				"{vectors:?} at QP {qp}: {:.1} over {most:.1}",
				error.sqrt()
			);
			all.push(levels);
		}
		if want.is_empty() {
			want = all;
		} else {
			assert!(want == all, "{vectors:?} codes other levels");
		}
	});
}

/// One vector from two references isn't uniform, which the deblocking filter takes as having no edge inside.
#[test]
fn one_vector_from_two_references_is_not_uniform() {
	for (ref_tags, uniform) in [([7; 4], true), ([7, 7, 8, 8], false), ([7, 8, 7, 8], false)] {
		let coded = Coded {
			mv: Some([[4, -8]; 4]),
			ref_idx: ref_tags.map(|tag| (tag - 7) as u8),
			ref_tags,
			modes: [2; 16],
			right: [0; 8],
			bottom: [0; 8],
			luma: [0; 16],
			chroma: [[0; 8]; 2],
			qp: None,
			pcm: false,
			transform_8x8: false,
			coded: 0,
			syntax: Neighbour::new(&Mb::new()),
		};
		let (mut motion, mut mbs) = (Motion::new(), Mbs::default());
		motion.reset_motion(1).unwrap();
		mbs.reset_picture(1, 1).unwrap();
		coded.store(0, &mut 26, &mut motion, &mut mbs);
		assert_eq!((mbs.uniform[0], motion.refs[0][0]), (uniform, ref_tags));
	}
}
