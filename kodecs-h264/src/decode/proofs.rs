//! Kani proofs that the scalar kernels compute what ITU-T H.264's equations give.
//!
//! Each model transcribes the (05/2003) edition, which ITU serves free, and the equation and
//! table numbers here are that edition's. The scaling models take the later editions' form
//! with flat scaling matrices, `LevelScale4x4 = 16 * LevelScale` and shifts 4 bits shorter,
//! as the code does: algebraically equal to 2003's, but SAT cannot prove two multipliers equal
//! across all QPs in time. The models transcribe their own copies of Tables 8-12, 8-14, and
//! 8-15 and the matrix `v` (8-253), so the proofs check the crate's copies too. Each harness
//! states its bound.

use super::mc::{Kernels, PAD, Plane, Set, apply, plan};
use super::{deblock, slice, transform};

/// `Clip3(x, y, z)`.
fn clip3(x: i32, y: i32, z: i32) -> i32 {
	if z < x {
		x
	} else if z > y {
		y
	} else {
		z
	}
}

/// `Clip1` for 8-bit samples.
fn clip1(z: i32) -> i32 {
	clip3(0, 255, z)
}

/// Whether `v` is within 16 bits, the range a conforming stream keeps scaled coefficients and
/// the transforms' values within (8.5).
fn fits(v: i32) -> bool {
	(-(1 << 15)..1 << 15).contains(&v)
}

/// A 16-bit signed value, the range 8.5 bounds scaled coefficients to.
fn i16_range() -> i32 {
	kani::any_where(|v: &i32| fits(*v))
}

/// A coefficient level an 8-bit stream may code, within `-2^15..=2^15` (7.4.5.3.3): CAVLC's
/// `level_prefix` of at most 15 codes stays inside it, and CABAC reaches both ends.
fn level() -> i32 {
	kani::any_where(|v: &i32| (-(1 << 15)..=1 << 15).contains(v))
}

/// The matrix `v` (8-253).
const V: [[i32; 3]; 6] = [
	[10, 16, 13],
	[11, 18, 14],
	[13, 20, 16],
	[14, 23, 18],
	[16, 25, 20],
	[18, 29, 23],
];

/// `LevelScale(m, i, j)` (8-252), times the flat weight 16 of the later editions'
/// `LevelScale4x4`.
fn level_scale(m: usize, i: usize, j: usize) -> i32 {
	16 * norm_adjust(m, i, j)
}

/// 2003's `LevelScale(m, i, j)` (8-252), the later editions' `normAdjust4x4`.
fn norm_adjust(m: usize, i: usize, j: usize) -> i32 {
	if i % 2 == 0 && j % 2 == 0 {
		V[m][0]
	} else if i % 2 == 1 && j % 2 == 1 {
		V[m][1]
	} else {
		V[m][2]
	}
}

/// The zig-zag scan of Table 8-12: scan index to `(i, j)` of `c`, row then column.
const ZIGZAG: [(usize, usize); 16] = [
	(0, 0),
	(0, 1),
	(1, 0),
	(2, 0),
	(1, 1),
	(0, 2),
	(0, 3),
	(1, 2),
	(2, 1),
	(3, 0),
	(3, 1),
	(2, 2),
	(1, 3),
	(2, 3),
	(3, 2),
	(3, 3),
];

/// Scaling a 4x4 block at `qp` (8.5.8, 8-264 and 8-265's later form) matches for every level,
/// both for the whole scan and for the AC scan with a DC coded apart, and is refused exactly
/// when a scaled coefficient leaves 16 bits.
fn scale(qp: i32) {
	let levels: [i32; 16] = core::array::from_fn(|_| level());
	for first in 0..2 {
		// A block whose DC was coded apart, Intra16x16 or chroma, starts its scan at 1.
		let dc: Option<i32> = if first == 1 { Some(kani::any()) } else { None };
		let mut c = [[0i32; 4]; 4];
		for (idx, &(i, j)) in ZIGZAG.iter().enumerate().skip(first) {
			c[i][j] = levels[idx - first];
		}
		let mut out = [0; 16];
		let result = transform::scale(&levels, first, qp, dc, &mut out);
		let mut want = [0; 16];
		for i in 0..4 {
			for j in 0..4 {
				want[4 * i + j] = match dc {
					Some(dc) if i == 0 && j == 0 => dc,
					_ => {
						let product = c[i][j] * level_scale(qp as usize % 6, i, j);
						if qp >= 24 {
							product << (qp / 6 - 4)
						} else {
							(product + (1 << (3 - qp / 6))) >> (4 - qp / 6)
						}
					}
				};
			}
		}
		// The DC coded apart was already checked where it was derived.
		if want.iter().skip(first).all(|&d| fits(d)) {
			assert!(result.is_ok());
			assert_eq!(out, want);
		} else {
			assert!(result.is_err());
		}
	}
}

/// The 4x4 inverse transform and picture construction (8-266 to 8-282, then `Clip1` of
/// prediction plus residual) match for every prediction and every `d` in 8.5.8's 16-bit range,
/// without assuming its range on the intermediate values. Rows are 4 samples apart.
#[kani::proof]
fn add4x4() {
	let d: [i32; 16] = core::array::from_fn(|_| i16_range());
	let pred: [u8; 16] = kani::any();
	let mut dst = pred;
	transform::add4x4(&d, &mut dst, 4);

	let d = |i: usize, j: usize| d[4 * i + j];
	let mut f = [[0i32; 4]; 4];
	for i in 0..4 {
		let e = [
			d(i, 0) + d(i, 2),
			d(i, 0) - d(i, 2),
			(d(i, 1) >> 1) - d(i, 3),
			d(i, 1) + (d(i, 3) >> 1),
		];
		f[i] = [e[0] + e[3], e[1] + e[2], e[1] - e[2], e[0] - e[3]];
	}
	for j in 0..4 {
		let g = [
			f[0][j] + f[2][j],
			f[0][j] - f[2][j],
			(f[1][j] >> 1) - f[3][j],
			f[1][j] + (f[3][j] >> 1),
		];
		let h = [g[0] + g[3], g[1] + g[2], g[1] - g[2], g[0] - g[3]];
		for i in 0..4 {
			let r = (h[i] + 32) >> 6;
			assert_eq!(i32::from(dst[4 * i + j]), clip1(i32::from(pred[4 * i + j]) + r));
		}
	}
}

/// The Intra16x16 luma DC transform and scaling at `qp` (8-254, then 8-255 and 8-256's later
/// form) match for every level, refused exactly when a `dcY` leaves 16 bits, without assuming
/// 8.5.6's range on `f`.
fn luma_dc(qp: i32) {
	let levels: [i32; 16] = core::array::from_fn(|_| level());
	let mut c = [[0i32; 4]; 4];
	for (idx, &(i, j)) in ZIGZAG.iter().enumerate() {
		c[i][j] = levels[idx];
	}
	const A: [[i32; 4]; 4] = [[1, 1, 1, 1], [1, 1, -1, -1], [1, -1, -1, 1], [1, -1, 1, -1]];
	// `A (c A)`: in the code's order, as SAT cannot prove two adder trees equal in time.
	let f = mul4(&A, &mul4(&c, &A));
	let mut dc = [0; 16];
	let result = transform::luma_dc(&levels, qp, &mut dc);
	let scale = level_scale(qp as usize % 6, 0, 0);
	let want: [i32; 16] = core::array::from_fn(|at| {
		let f = f[at / 4][at % 4];
		if qp >= 36 {
			(f * scale) << (qp / 6 - 6)
		} else {
			(f * scale + (1 << (5 - qp / 6))) >> (6 - qp / 6)
		}
	});
	if want.iter().all(|&v| fits(v)) {
		assert!(result.is_ok());
		assert_eq!(dc, want);
	} else {
		assert!(result.is_err());
	}
}

/// The 4x4 matrix product `a b`.
fn mul4(a: &[[i32; 4]; 4], b: &[[i32; 4]; 4]) -> [[i32; 4]; 4] {
	core::array::from_fn(|i| core::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
}

/// The chroma DC transform and scaling at `qp` (8-257, then 8-258 and 8-259's later form) match
/// for every level, refused exactly when a `dcC` leaves 16 bits. The model computes in `i64`,
/// as the code does, since the shifted product can pass `i32` before the shift right.
fn chroma_dc(qp: i32) {
	let levels: [i32; 4] = core::array::from_fn(|_| level());
	let c = [[levels[0], levels[1]], [levels[2], levels[3]]];
	let a = [[1, 1], [1, -1]];
	let ac: [[i32; 2]; 2] = core::array::from_fn(|i| core::array::from_fn(|j| a[i][0] * c[0][j] + a[i][1] * c[1][j]));
	let f: [[i32; 2]; 2] = core::array::from_fn(|i| core::array::from_fn(|j| ac[i][0] * a[0][j] + ac[i][1] * a[1][j]));
	let scale = i64::from(level_scale(qp as usize % 6, 0, 0));
	let want = f.map(|row| row.map(|f| ((i64::from(f) * scale) << (qp / 6)) >> 5));
	let want = [want[0][0], want[0][1], want[1][0], want[1][1]];
	match transform::chroma_dc(&levels, qp) {
		Ok(dc) => {
			assert!(want.iter().all(|&v| fits_i64(v)));
			assert_eq!(dc.map(i64::from), want);
		}
		Err(_) => assert!(!want.iter().all(|&v| fits_i64(v))),
	}
}

/// [`fits`] for an `i64`.
fn fits_i64(v: i64) -> bool {
	(-(1 << 15)..1 << 15).contains(&v)
}

/// One harness per QP for each scaling check: one formula over every QP is too large for
/// CBMC, while each QP alone multiplies by constants.
macro_rules! per_qp {
	($($qp:literal: $scale:ident $luma_dc:ident $($chroma_dc:ident)?;)*) => {$(
		#[kani::proof]
		fn $scale() {
			scale($qp)
		}

		#[kani::proof]
		fn $luma_dc() {
			luma_dc($qp)
		}

		$(
			#[kani::proof]
			fn $chroma_dc() {
				chroma_dc($qp)
			}
		)?
	)*};
}

// QP'C stops at 39 (Table 8-13), so chroma DC takes no higher QP.
per_qp! {
	0: scale_0 luma_dc_0 chroma_dc_0;
	1: scale_1 luma_dc_1 chroma_dc_1;
	2: scale_2 luma_dc_2 chroma_dc_2;
	3: scale_3 luma_dc_3 chroma_dc_3;
	4: scale_4 luma_dc_4 chroma_dc_4;
	5: scale_5 luma_dc_5 chroma_dc_5;
	6: scale_6 luma_dc_6 chroma_dc_6;
	7: scale_7 luma_dc_7 chroma_dc_7;
	8: scale_8 luma_dc_8 chroma_dc_8;
	9: scale_9 luma_dc_9 chroma_dc_9;
	10: scale_10 luma_dc_10 chroma_dc_10;
	11: scale_11 luma_dc_11 chroma_dc_11;
	12: scale_12 luma_dc_12 chroma_dc_12;
	13: scale_13 luma_dc_13 chroma_dc_13;
	14: scale_14 luma_dc_14 chroma_dc_14;
	15: scale_15 luma_dc_15 chroma_dc_15;
	16: scale_16 luma_dc_16 chroma_dc_16;
	17: scale_17 luma_dc_17 chroma_dc_17;
	18: scale_18 luma_dc_18 chroma_dc_18;
	19: scale_19 luma_dc_19 chroma_dc_19;
	20: scale_20 luma_dc_20 chroma_dc_20;
	21: scale_21 luma_dc_21 chroma_dc_21;
	22: scale_22 luma_dc_22 chroma_dc_22;
	23: scale_23 luma_dc_23 chroma_dc_23;
	24: scale_24 luma_dc_24 chroma_dc_24;
	25: scale_25 luma_dc_25 chroma_dc_25;
	26: scale_26 luma_dc_26 chroma_dc_26;
	27: scale_27 luma_dc_27 chroma_dc_27;
	28: scale_28 luma_dc_28 chroma_dc_28;
	29: scale_29 luma_dc_29 chroma_dc_29;
	30: scale_30 luma_dc_30 chroma_dc_30;
	31: scale_31 luma_dc_31 chroma_dc_31;
	32: scale_32 luma_dc_32 chroma_dc_32;
	33: scale_33 luma_dc_33 chroma_dc_33;
	34: scale_34 luma_dc_34 chroma_dc_34;
	35: scale_35 luma_dc_35 chroma_dc_35;
	36: scale_36 luma_dc_36 chroma_dc_36;
	37: scale_37 luma_dc_37 chroma_dc_37;
	38: scale_38 luma_dc_38 chroma_dc_38;
	39: scale_39 luma_dc_39 chroma_dc_39;
	40: scale_40 luma_dc_40;
	41: scale_41 luma_dc_41;
	42: scale_42 luma_dc_42;
	43: scale_43 luma_dc_43;
	44: scale_44 luma_dc_44;
	45: scale_45 luma_dc_45;
	46: scale_46 luma_dc_46;
	47: scale_47 luma_dc_47;
	48: scale_48 luma_dc_48;
	49: scale_49 luma_dc_49;
	50: scale_50 luma_dc_50;
	51: scale_51 luma_dc_51;
}

/// α by indexA, and β by indexB (Table 8-14).
const ALPHA: [i32; 52] = [
	0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 5, 6, 7, 8, 9, 10, 12, 13, 15, 17, 20, 22, 25, 28, 32, 36,
	40, 45, 50, 56, 63, 71, 80, 90, 101, 113, 127, 144, 162, 182, 203, 226, 255, 255,
];
const BETA: [i32; 52] = [
	0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11,
	11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17, 18, 18,
];

/// tC0 by bS 1 to 3, then indexA (Table 8-15).
const TC0: [[i32; 52]; 3] = [
	[
		0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2,
		3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10, 11, 13,
	],
	[
		0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3,
		3, 4, 4, 5, 5, 6, 7, 8, 8, 10, 11, 12, 13, 15, 17,
	],
	[
		0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4,
		5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 23, 25,
	],
];

/// One line of the deblocking filter (8-333 to 8-360) matches for every 8 samples, bS, indexA,
/// and indexB, luma and chroma. A chroma line's p3, p2, q2, and q3 are outside it.
#[kani::proof]
fn deblock_line() {
	let line: [u8; 8] = kani::any();
	let bs: u8 = kani::any_where(|bs| *bs <= 4);
	let index_a: usize = kani::any_where(|i| *i <= 51);
	let index_b: usize = kani::any_where(|i| *i <= 51);
	let chroma: bool = kani::any();
	let got = deblock::filter_line(line, bs, index_a, index_b, chroma).unwrap_or(line);

	let [p3, p2, p1, p0, q0, q1, q2, q3] = line.map(i32::from);
	let (alpha, beta) = (ALPHA[index_a], BETA[index_b]);
	let filter = bs != 0 && (p0 - q0).abs() < alpha && (p1 - p0).abs() < beta && (q1 - q0).abs() < beta;
	let ap = (p2 - p0).abs();
	let aq = (q2 - q0).abs();
	// p'2 to q'2 (8.7.2), with p3 and q3 passing through.
	let want = if !filter {
		[p3, p2, p1, p0, q0, q1, q2, q3]
	} else if bs < 4 {
		let tc0 = TC0[bs as usize - 1][index_a];
		let tc = if chroma {
			tc0 + 1
		} else {
			tc0 + i32::from(ap < beta) + i32::from(aq < beta)
		};
		let delta = clip3(-tc, tc, (((q0 - p0) << 2) + (p1 - q1) + 4) >> 3);
		let p1f = if !chroma && ap < beta {
			p1 + clip3(-tc0, tc0, (p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1)
		} else {
			p1
		};
		let q1f = if !chroma && aq < beta {
			q1 + clip3(-tc0, tc0, (q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1)
		} else {
			q1
		};
		[p3, p2, p1f, clip1(p0 + delta), clip1(q0 - delta), q1f, q2, q3]
	} else {
		let near = (p0 - q0).abs() < (alpha >> 2) + 2;
		let [p0f, p1f, p2f] = if !chroma && ap < beta && near {
			[
				(p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3,
				(p2 + p1 + p0 + q0 + 2) >> 2,
				(2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3,
			]
		} else {
			[(2 * p1 + p0 + q1 + 2) >> 2, p1, p2]
		};
		let [q0f, q1f, q2f] = if !chroma && aq < beta && near {
			[
				(p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3,
				(p0 + q0 + q1 + q2 + 2) >> 2,
				(2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3,
			]
		} else {
			[(2 * q1 + q0 + p1 + 2) >> 2, q1, q2]
		};
		[p3, p2f, p1f, p0f, q0f, q1f, q2f, q3]
	};
	// A concrete bound: a range on the symbolic `chroma` would leave CBMC unwinding forever.
	for i in 0..8 {
		if !chroma || (2..6).contains(&i) {
			assert_eq!(i32::from(got[i]), want[i]);
		}
	}
}

/// Luma prediction through `plan` and `apply` (8-185 to 8-205 and Table 8-11) at quarter-sample
/// fraction (`fx`, `fy`) matches for every sample, over a 4 by 2 block: the kernels repeat the
/// same expression at every sample, so the bound covers each kernel and each pair `average`
/// takes. The model takes `j` from the horizontal intermediates (8-190), as the code does:
/// the spec gives 8-189 as equal, but SAT cannot prove the two sums equal in time.
fn luma_interpolation(fx: u8, fy: u8) {
	const W: usize = 4;
	const H: usize = 2;
	// The footprint `apply` reads: two samples before the block, three after, and one more.
	const STRIDE: usize = W + 6;
	let src: [u8; STRIDE * (H + 6)] = kani::any();
	// The integer sample at (x, y) from the block's top-left G.
	let at = |x: i32, y: i32| i32::from(src[((y + 2) as usize) * STRIDE + (x + 2) as usize]);
	let tap = |p: [i32; 6]| p[0] - 5 * p[1] + 20 * p[2] + 20 * p[3] - 5 * p[4] + p[5];
	let b1 = |x: i32, y: i32| tap([-2, -1, 0, 1, 2, 3].map(|d| at(x + d, y)));
	let h1 = |x: i32, y: i32| tap([-2, -1, 0, 1, 2, 3].map(|d| at(x, y + d)));
	let half = |v: i32| clip1((v + 16) >> 5);
	let avg = |a: i32, b: i32| (a + b + 1) >> 1;
	let kernels = Kernels::new(Set::Scalar).expect("the scalar kernels run everywhere");
	let mut dst = [0u8; W * H];
	apply(&kernels, &mut dst, W, &src, 0, STRIDE, W, H, plan(fx, fy));
	for y in 0..H as i32 {
		for x in 0..W as i32 {
			let g = at(x, y);
			let b = half(b1(x, y));
			let h = half(h1(x, y));
			let m = half(h1(x + 1, y));
			let s = half(b1(x, y + 1));
			let j = clip1((tap([-2, -1, 0, 1, 2, 3].map(|d| b1(x, y + d))) + 512) >> 10);
			let want = match (fx, fy) {
				(0, 0) => g,
				(0, 1) => avg(g, h),
				(0, 2) => h,
				(0, 3) => avg(at(x, y + 1), h),
				(1, 0) => avg(g, b),
				(1, 1) => avg(b, h),
				(1, 2) => avg(h, j),
				(1, 3) => avg(h, s),
				(2, 0) => b,
				(2, 1) => avg(b, j),
				(2, 2) => j,
				(2, 3) => avg(j, s),
				(3, 0) => avg(at(x + 1, y), b),
				(3, 1) => avg(b, m),
				(3, 2) => avg(j, m),
				_ => avg(m, s),
			};
			assert_eq!(i32::from(dst[y as usize * W + x as usize]), want);
		}
	}
}

/// One harness per quarter-sample fraction.
macro_rules! per_fraction {
	($($name:ident = $fx:literal, $fy:literal;)*) => {$(
		#[kani::proof]
		fn $name() {
			luma_interpolation($fx, $fy)
		}
	)*};
}

per_fraction! {
	luma_0_0 = 0, 0;
	luma_0_1 = 0, 1;
	luma_0_2 = 0, 2;
	luma_0_3 = 0, 3;
	luma_1_0 = 1, 0;
	luma_1_1 = 1, 1;
	luma_1_2 = 1, 2;
	luma_1_3 = 1, 3;
	luma_2_0 = 2, 0;
	luma_2_1 = 2, 1;
	luma_2_2 = 2, 2;
	luma_2_3 = 2, 3;
	luma_3_0 = 3, 0;
	luma_3_1 = 3, 1;
	luma_3_2 = 3, 2;
	luma_3_3 = 3, 3;
}

/// Chroma prediction (8-206 to 8-214) matches for every sample and every eighth-sample
/// fraction, over a 2 by 2 block of a 2 by 2 reference, with the vector's integer part up to 3
/// samples past either edge, so each clip of 8-206 to 8-213 binds on both sides.
#[kani::proof]
fn chroma_interpolation() {
	const N: usize = 2;
	let mut src = Plane::new(N, N);
	let samples: [[u8; N]; N] = kani::any();
	for (y, row) in samples.iter().enumerate() {
		for (x, &v) in row.iter().enumerate() {
			src.data[(y + PAD) * src.stride + x + PAD] = v;
		}
	}
	let at =
		|x: i32, y: i32| i32::from(samples[clip3(0, N as i32 - 1, y) as usize][clip3(0, N as i32 - 1, x) as usize]);
	let mut dst = [0u8; N * N];
	// Symbolic, not a loop over each: 64 unrolled passes over two padded planes exhaust CBMC.
	let (fx, fy): (i32, i32) = (
		kani::any_where(|f| (0..8).contains(f)),
		kani::any_where(|f| (0..8).contains(f)),
	);
	let ix: i32 = kani::any_where(|v| (-3..=3).contains(v));
	let iy: i32 = kani::any_where(|v| (-3..=3).contains(v));
	slice::inter::chroma(&mut dst, N, &src, 0, 0, N, N, [8 * ix + fx, 8 * iy + fy]);
	for y in 0..N {
		for x in 0..N {
			let (xi, yi) = (ix + x as i32, iy + y as i32);
			let want = ((8 - fx) * (8 - fy) * at(xi, yi)
				+ fx * (8 - fy) * at(xi + 1, yi)
				+ (8 - fx) * fy * at(xi, yi + 1)
				+ fx * fy * at(xi + 1, yi + 1)
				+ 32) >> 6;
			assert_eq!(i32::from(dst[y * N + x]), want);
		}
	}
}
