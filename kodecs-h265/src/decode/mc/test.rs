use super::*;

#[test]
fn vectors_match_the_equations() {
	each_vectors(|vectors| {
		println!("{vectors:?}");
		check::sweep();
	});
}

/// The smallest block, small enough for Miri.
#[test]
fn one_block_matches_its_twin() {
	let case = check::Case {
		width: 8,
		height: 8,
		across: 3,
		down: 2,
		src_pad: 1,
		dst_pad: 1,
		weights: [Weight { weight: 70, offset: 3 }, Weight { weight: -9, offset: -5 }],
		denominator: 7,
	};
	let mut memory = [check::Exact(Vec::new()), check::Exact(Vec::new())];
	check::block(case, &[0, 255, 17, 90, 3, 200, 141], &mut memory);
}

/// The twin itself, against the sums of (8-228) and the like written out for one position, and a flat block, which no filter changes.
#[test]
fn twin_matches_worked_samples() {
	let area = Area {
		stride: 71,
		at: 0,
		width: 8,
		height: 8,
	};
	let mut src = vec![0_u8; 71 * 16];
	let mut out = vec![0_i16; 4096];
	// Interpolated samples, without the bias of 8192.
	let sums = |out: &[i16], at: usize, step: usize| -> Vec<i32> {
		(0..8).map(|i| i32::from(out[at + i * step]) + 8192).collect()
	};
	// A single bright sample shows the taps in reverse, across and down.
	src[7 * 71 + 7] = 1;
	assert!(scalar_luma(&mut out, &src, area, 1, 0));
	assert_eq!(sums(&out, 4 * 64, 1), [0, 1, -5, 17, 58, -10, 4, -1]);
	assert!(scalar_luma(&mut out, &src, area, 0, 3));
	assert_eq!(sums(&out, 4, 64), [-1, 4, -10, 58, 17, -5, 1, 0]);
	assert!(scalar_chroma(&mut out, &src, area, 3, 0));
	assert_eq!(sums(&out, 6 * 64, 1), [0, 0, 0, 0, -4, 28, 46, -6]);
	src.fill(200);
	for (across, down) in [(0, 0), (1, 0), (0, 2), (3, 1)] {
		assert!(scalar_luma(&mut out, &src, area, across, down));
		assert!(sums(&out, 0, 1).iter().all(|&it| it == 200 << 6));
	}
}

/// The largest and the smallest sums of two passes, 33150 and -16830, which don't both fit in 16 bits without a bias.
#[test]
fn extremes_do_not_wrap() {
	let area = Area {
		stride: 71,
		at: 0,
		width: 8,
		height: 8,
	};
	each_vectors(|vectors| {
		let [mut high, mut low] = [vec![0_i16; 4096], vec![0; 4096]];
		let mut rows = vec![0_i16; 71 * 64];
		for (out, is_high, sum, expected_u8) in [(&mut high, true, 33150, 255u8), (&mut low, false, -16830, 0u8)] {
			let src = check::extreme(area.stride, 71 * 16, is_high);
			assert!(luma(out, &mut rows, &src, area, 2, 2));
			assert_eq!(i32::from(out[0]) + 8192, sum, "{vectors:?}");
			let mut dst = [7_u8; 64];
			assert!(luma_direct(&mut dst, 0, 8, &mut rows, &src, area, 2, 2));
			assert_eq!(dst[0], expected_u8, "direct {vectors:?}");
		}
		let weights = [Weight { weight: 64, offset: 0 }; 2];
		for (first, second, bi, wanted) in [
			(&high, &high, false, 255),
			(&low, &low, false, 0),
			(&high, &low, true, 128),
			(&high, &high, true, 255),
			(&low, &low, true, 0),
		] {
			let mut dst = [7_u8; 64];
			assert!(average(&mut dst, 0, 8, 8, 8, first, second, bi));
			assert_eq!(dst[0], wanted, "{vectors:?}, bi {bi}");
			// The same as the default, with weights of 1.
			let denominator = 12;
			assert!(weigh(&mut dst, 0, 8, 8, 8, first, second, weights, bi, denominator));
			assert_eq!(dst[0], wanted, "{vectors:?}, weighted, bi {bi}");
		}
	});
}

/// Whatever doesn't fit is refused, and leaves the destination as it was.
#[test]
fn refuses_what_does_not_fit() {
	let area = Area {
		stride: 71,
		at: 0,
		width: 64,
		height: 64,
	};
	let src = vec![7_u8; 71 * 72];
	let (mut out, mut rows) = (vec![1_i16; 4096], vec![0_i16; 71 * 64]);
	assert!(luma(&mut out, &mut rows, &src, area, 1, 1));
	out.fill(1);
	let refused = [
		Area { at: 1, ..area },
		Area { at: usize::MAX, ..area },
		Area { width: 65, ..area },
		Area { height: 65, ..area },
		Area {
			stride: usize::MAX,
			..area
		},
	];
	for area in refused {
		assert!(!luma(&mut out, &mut rows, &src, area, 1, 1));
	}
	assert!(!luma(&mut out, &mut rows, &src[1..], area, 1, 1));
	assert!(!luma(&mut out, &mut rows, &src, area, 4, 0));
	assert!(!luma(&mut out[1..], &mut rows, &src, area, 1, 1));
	assert!(!luma(&mut out, &mut rows[1..], &src, area, 1, 1));
	assert!(
		!chroma(&mut out, &mut rows, &src, area, 1, 1),
		"chroma has 32 samples at most"
	);
	assert!(out.iter().all(|&it| it == 1));

	let buffer = vec![64_i16; 4096];
	let mut dst = vec![9_u8; 15 * 20 + 16];
	assert!(average(&mut dst, 0, 20, 16, 16, &buffer, &buffer, true));
	dst.fill(9);
	assert!(!average(&mut dst, 1, 20, 16, 16, &buffer, &buffer, true));
	assert!(!average(&mut dst, 0, 21, 16, 16, &buffer, &buffer, true));
	assert!(!average(&mut dst, 0, 20, 15, 16, &buffer, &buffer, true));
	assert!(!average(&mut dst, 0, usize::MAX, 16, 16, &buffer, &buffer, true));
	assert!(!average(&mut dst, 0, 20, 16, 16, &buffer[1..], &buffer, true));
	let weights = [Weight { weight: 1, offset: 0 }; 2];
	assert!(!weigh(&mut dst, 0, 20, 16, 16, &buffer, &buffer, weights, true, 14));
	let small_area = Area {
		width: 16,
		height: 16,
		..area
	};
	assert!(!luma_direct(&mut dst, 1, 20, &mut rows, &src, small_area, 1, 1));
	assert!(!luma_direct(&mut dst, 0, 20, &mut rows, &src, small_area, 4, 0));
	assert!(!luma_direct(&mut dst, 0, 20, &mut rows[1..], &src, small_area, 1, 1));
	assert!(!luma_direct(
		&mut dst,
		0,
		20,
		&mut rows,
		&src,
		Area {
			width: 15,
			..small_area
		},
		1,
		1
	));
	assert!(!chroma_direct(&mut dst, 0, 20, &mut rows, &src, area, 1, 1));
	assert!(!chroma_direct(&mut dst, 0, 20, &mut rows, &src, small_area, 8, 0));
	assert!(dst.iter().all(|&it| it == 9));
}
