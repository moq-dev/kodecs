//! Scaling and inverse transforms for 8-bit 4:2:0 (8.5.6–8.5.13).

use super::tables::{NORM_ADJUST, NORM_CLASS, ZIGZAG, ZIGZAG_8X8};
use crate::syntax::{Error, Matrix};

/// The 4x4 scaling list when neither the SPS nor the PPS signals a matrix.
pub const FLAT_4X4: [u8; 16] = [16; 16];

/// Scaling lists selected for a slice (7.4.2.2), in scan order.
pub struct Scaling<'a>(pub Option<&'a Matrix>);

impl Scaling<'_> {
	/// A 4x4 list of Y, Cb, or Cr, by macroblock prediction kind (8.5.9).
	pub fn list4(&self, intra: bool, plane: usize) -> &[u8; 16] {
		self.0.map_or(&FLAT_4X4, |m| {
			&m.lists_4x4.as_chunks::<16>().0[3 * usize::from(!intra) + plane]
		})
	}

	/// The luma 8x8 list, by macroblock prediction kind (8.5.9).
	pub fn list8(&self, intra: bool) -> &[u8; 64] {
		self.0
			.map_or(&[16; 64], |m| &m.lists_8x8.as_chunks::<64>().0[usize::from(!intra)])
	}
}

/// Refuses a scaled coefficient outside the 16-bit range. This also keeps both inverse
/// transform passes within `i32`, including when decoding damaged input.
fn bounded(value: i64) -> Result<i32, Error> {
	i16::try_from(value).map(i32::from).map_err(|_| Error::Range)
}

/// Power-of-two scaling with rounding for a right shift.
fn scaled(product: i64, shift: i32) -> Result<i32, Error> {
	bounded(if shift >= 0 {
		product << shift
	} else {
		(product + (1 << (-shift - 1))) >> -shift
	})
}

/// What a block of `ROWS` by 4 coefficients scales by, for every block of a macroblock that shares
/// its list and QP.
pub struct Factors<const ROWS: usize> {
	/// Each coefficient's weight times its normalization, in raster order, within 15 bits.
	rows: [[i32; 4]; ROWS],
	/// The bits the products then shift left by, or rounding, right by when negative.
	shift: i32,
}

/// A 4x4 block's.
pub type Factors4x4 = Factors<4>;
/// An 8x8 block's, two rows of 4 to each of its own.
pub type Factors8x8 = Factors<16>;

impl<const ROWS: usize> Factors<ROWS> {
	/// `weights` are in the scan order `scan` inverts.
	#[inline(always)]
	fn with<const N: usize>(weights: &[u8; N], scan: &[usize; N], norm: &[[i32; 4]; ROWS], shift: i32) -> Self {
		let rows = if *weights == [16; N] {
			norm.map(|row| row.map(|norm| 16 * norm))
		} else {
			std::array::from_fn(|y| std::array::from_fn(|x| i32::from(weights[scan[4 * y + x]]) * norm[y][x]))
		};
		Self { rows, shift }
	}

	/// Scales the levels `level` gives by raster position into raster order, with `dc`, scaled apart,
	/// added to the first: a coefficient at a time, for a target without vectors or a block whose levels
	/// are too large for their lanes.
	#[inline(never)]
	fn apply(&self, level: impl Fn(usize) -> i32, dc: i32) -> Result<[[i32; 4]; ROWS], Error> {
		let mut d = self.rows;
		for (at, d) in d.as_flattened_mut().iter_mut().enumerate() {
			*d = scaled(i64::from(level(at)) * i64::from(*d), self.shift)?;
		}
		d[0][0] += dc;
		Ok(d)
	}
}

/// The scan position of each raster position of a 4x4 block.
const SCAN: [usize; 16] = {
	let mut scan = [0; 16];
	let mut i = 0;
	while i < 16 {
		scan[ZIGZAG[i] as usize] = i;
		i += 1;
	}
	scan
};

/// [`NORM_ADJUST`] by QP remainder and raster position.
const NORM_4X4: [[[i32; 4]; 4]; 6] = {
	let mut norm = [[[0; 4]; 4]; 6];
	let mut i = 0;
	while i < 6 * 16 {
		norm[i / 16][i / 4 % 4][i % 4] = NORM_ADJUST[i / 16][NORM_CLASS[i % 16] as usize];
		i += 1;
	}
	norm
};

impl Factors4x4 {
	/// The factors of 4x4 blocks at `qp` with `weights`, in scan order (8.5.9, 8.5.12.1).
	pub fn new(weights: &[u8; 16], qp: i32) -> Self {
		Self::with(weights, &SCAN, &NORM_4X4[(qp % 6) as usize], qp / 6 - 4)
	}

	/// Scales a block's levels, given in scan order, into raster order (8.5.6, 8.5.12.1). With `dc`,
	/// the DC coefficient coded and scaled apart, they start from scan position 1.
	#[cfg(any(test, feature = "encode"))]
	pub fn scale(&self, levels: &[i32; 16], dc: Option<i32>) -> Result<[i32; 16], Error> {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		// SAFETY: the target has the feature, by the `cfg`.
		if let Some(d) = unsafe { simd::scale4x4(levels, self, dc) } {
			return Ok(d);
		}
		self.scale_each(levels, dc)
	}

	/// [`scale`](Self::scale) a coefficient at a time.
	fn scale_each(&self, levels: &[i32; 16], dc: Option<i32>) -> Result<[i32; 16], Error> {
		let d = match dc {
			None => self.apply(|at| levels[SCAN[at]], 0),
			Some(dc) => self.apply(|at| if at == 0 { 0 } else { levels[SCAN[at] - 1] }, dc),
		};
		Ok(*d?.as_flattened().first_chunk().expect("16 coefficients"))
	}

	/// Scales a block's levels as [`scale`](Self::scale) does and adds their residual to the prediction
	/// in `dst` as [`add4x4`] does, or leaves it as it is where they are refused.
	pub fn add(&self, levels: &[i32; 16], dc: Option<i32>, dst: &mut [u8], stride: usize) -> Result<(), Error> {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		// SAFETY: the target has the feature, by the `cfg`.
		if unsafe { simd::add_scaled4x4(levels, self, dc, dst, stride) }.is_some() {
			return Ok(());
		}
		add4x4(&self.scale_each(levels, dc)?, dst, stride);
		Ok(())
	}
}

impl Factors8x8 {
	/// The factors of luma 8x8 blocks at `qp` with `weights`, in scan order (8.5.9, 8.5.13.1).
	pub fn new(weights: &[u8; 64], qp: i32) -> Self {
		Self::with(weights, &SCAN_8X8, &NORM_8X8[(qp % 6) as usize], qp / 6 - 6)
	}

	/// Scales a block's levels, in raster order (8.5.7, 8.5.13.1), and adds their residual to the
	/// prediction in `dst` as [`add8x8`] does, or leaves it as it is where they are refused.
	pub fn add(&self, levels: &[i32; 64], dst: &mut [u8], stride: usize) -> Result<(), Error> {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		// SAFETY: the target has the feature, by the `cfg`.
		if unsafe { simd::add_scaled8x8(levels, self, dst, stride) }.is_some() {
			return Ok(());
		}
		let d = self.apply(|at| levels[at], 0)?;
		add8x8(d.as_flattened().first_chunk().expect("64 coefficients"), dst, stride);
		Ok(())
	}
}

/// Scales one 4x4 block as [`Factors4x4::scale`] does, for the encoder: `first` is the scan position
/// `levels` start from, 1 where `dc` was coded apart.
#[cfg(any(test, feature = "encode"))]
pub fn scale(
	levels: &[i32; 16],
	first: usize,
	qp: i32,
	dc: Option<i32>,
	weights: &[u8; 16],
	out: &mut [i32; 16],
) -> Result<(), Error> {
	debug_assert_eq!(first, usize::from(dc.is_some()));
	*out = Factors4x4::new(weights, qp).scale(levels, dc)?;
	Ok(())
}

/// Adds a residual of `dc` alone to the prediction in `dst`, as [`add4x4`] does.
pub fn add_dc4x4(dc: i32, dst: &mut [u8], stride: usize) {
	let residual = (dc + 32) >> 6;
	let (up, down) = (residual.clamp(0, 255) as u8, (-residual).clamp(0, 255) as u8);
	let mut rows: [i32; 4] = std::array::from_fn(|y| {
		let row = dst[y * stride..].first_chunk().expect("4 samples");
		i32::from_le_bytes(*row)
	});
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	// SAFETY: the target has the feature, by the `cfg`.
	unsafe {
		rows = simd::offset(rows, up, down);
	}
	#[cfg(not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	)))]
	for row in &mut rows {
		*row = i32::from_le_bytes(
			row.to_le_bytes()
				.map(|sample| sample.saturating_add(up).saturating_sub(down)),
		);
	}
	for (y, row) in rows.into_iter().enumerate() {
		dst[y * stride..][..4].copy_from_slice(&row.to_le_bytes());
	}
}

/// The 4x4 inverse transform (8.5.12.2), adding the residual to the prediction in `dst`, 4
/// samples of each of 4 rows `stride` apart, clipped to 8 bits.
pub fn add4x4(d: &[i32; 16], dst: &mut [u8], stride: usize) {
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	// SAFETY: the target has the feature, by the `cfg`.
	unsafe {
		simd::add4x4(d, dst, stride)
	}
	#[cfg(not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	)))]
	scalar::add4x4(d, dst, stride)
}

/// Intra 16x16 luma DC (8.5.10): the inverse Hadamard of the 16 DC levels, in scan order, then
/// their scaling, into `dc` by block position in raster order.
pub fn luma_dc(levels: &[i32; 16], qp: i32, weight: u8, dc: &mut [i32; 16]) -> Result<(), Error> {
	let mut c = [0i32; 16];
	for (i, &level) in levels.iter().enumerate() {
		c[ZIGZAG[i] as usize] = level;
	}
	let f = hadamard4(&c);
	let factor = i64::from(weight) * i64::from(NORM_ADJUST[(qp % 6) as usize][0]);
	for (out, f) in dc.iter_mut().zip(f) {
		*out = scaled(i64::from(f) * factor, qp / 6 - 6)?;
	}
	Ok(())
}

/// `A c A` with the 4x4 Hadamard matrix (8-320).
pub fn hadamard4(c: &[i32; 16]) -> [i32; 16] {
	let mut t = [0i32; 16];
	for i in 0..4 {
		let r = &c[4 * i..4 * i + 4];
		t[4 * i] = r[0] + r[1] + r[2] + r[3];
		t[4 * i + 1] = r[0] + r[1] - r[2] - r[3];
		t[4 * i + 2] = r[0] - r[1] - r[2] + r[3];
		t[4 * i + 3] = r[0] - r[1] + r[2] - r[3];
	}
	let mut f = [0i32; 16];
	for j in 0..4 {
		let c = [t[j], t[4 + j], t[8 + j], t[12 + j]];
		f[j] = c[0] + c[1] + c[2] + c[3];
		f[4 + j] = c[0] + c[1] - c[2] - c[3];
		f[8 + j] = c[0] - c[1] - c[2] + c[3];
		f[12 + j] = c[0] - c[1] + c[2] - c[3];
	}
	f
}

/// 4:2:0 chroma DC (8.5.11): the 2x2 inverse transform of the four DC levels, raster order,
/// then their scaling at `qp`, QP'C.
pub fn chroma_dc(levels: &[i32; 4], qp: i32, weight: u8) -> Result<[i32; 4], Error> {
	let c = levels;
	let f = [
		c[0] + c[1] + c[2] + c[3],
		c[0] - c[1] + c[2] - c[3],
		c[0] + c[1] - c[2] - c[3],
		c[0] - c[1] - c[2] + c[3],
	];
	let factor = i64::from(weight) * i64::from(NORM_ADJUST[(qp % 6) as usize][0]);
	let mut dc = [0; 4];
	for (out, f) in dc.iter_mut().zip(f) {
		*out = bounded(((i64::from(f) * factor) << (qp / 6)) >> 5)?;
	}
	Ok(dc)
}

/// The normalization factor by QP remainder and position (8-317, 8-318). The classes repeat
/// every four rows and columns.
const NORM_ADJUST_8X8: [[i32; 6]; 6] = [
	[20, 18, 32, 19, 25, 24],
	[22, 19, 35, 21, 28, 26],
	[26, 23, 42, 24, 33, 31],
	[28, 25, 45, 26, 35, 33],
	[32, 28, 51, 30, 40, 38],
	[36, 32, 58, 34, 46, 43],
];
const NORM_CLASS_8X8: [[usize; 4]; 4] = [[0, 3, 4, 3], [3, 1, 5, 1], [4, 5, 2, 5], [3, 1, 5, 1]];

/// The scan position of each raster position of an 8x8 block.
const SCAN_8X8: [usize; 64] = {
	let mut scan = [0; 64];
	let mut i = 0;
	while i < 64 {
		scan[ZIGZAG_8X8[i] as usize] = i;
		i += 1;
	}
	scan
};

/// [`NORM_ADJUST_8X8`] by QP remainder and raster position, in fours.
const NORM_8X8: [[[i32; 4]; 16]; 6] = {
	let mut norm = [[[0; 4]; 16]; 6];
	let mut i = 0;
	while i < 6 * 64 {
		norm[i / 64][i / 4 % 16][i % 4] = NORM_ADJUST_8X8[i / 64][NORM_CLASS_8X8[i / 8 % 4][i % 4]];
		i += 1;
	}
	norm
};

/// The 8x8 inverse transform (8.5.13.2), adding the residual to the prediction in `dst`, 8
/// samples of each of 8 rows `stride` apart, clipped to 8 bits.
pub fn add8x8(d: &[i32; 64], dst: &mut [u8], stride: usize) {
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	// SAFETY: the target has the feature, by the `cfg`.
	unsafe {
		simd::add8x8(d, dst, stride)
	}
	#[cfg(not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	)))]
	scalar::add8x8(d, dst, stride)
}

/// The transforms written from the spec's equations: the twins the tests hold [`simd`] to, and what
/// a target without vectors runs.
#[cfg(any(
	test,
	not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))
))]
mod scalar {
	/// [`add4x4`](super::add4x4), a row and a column at a time.
	pub fn add4x4(d: &[i32; 16], dst: &mut [u8], stride: usize) {
		let mut f = [0i32; 16];
		for i in 0..4 {
			let r = &d[4 * i..4 * i + 4];
			let e = [r[0] + r[2], r[0] - r[2], (r[1] >> 1) - r[3], r[1] + (r[3] >> 1)];
			f[4 * i] = e[0] + e[3];
			f[4 * i + 1] = e[1] + e[2];
			f[4 * i + 2] = e[1] - e[2];
			f[4 * i + 3] = e[0] - e[3];
		}
		for j in 0..4 {
			let c = [f[j], f[4 + j], f[8 + j], f[12 + j]];
			let g = [c[0] + c[2], c[0] - c[2], (c[1] >> 1) - c[3], c[1] + (c[3] >> 1)];
			let h = [g[0] + g[3], g[1] + g[2], g[1] - g[2], g[0] - g[3]];
			for (i, h) in h.into_iter().enumerate() {
				let at = i * stride + j;
				dst[at] = (i32::from(dst[at]) + ((h + 32) >> 6)).clamp(0, 255) as u8;
			}
		}
	}

	/// A row or column of the 8x8 inverse transform (8-358 to 8-381).
	fn inverse8([d0, d1, d2, d3, d4, d5, d6, d7]: [i32; 8]) -> [i32; 8] {
		let e0 = d0 + d4;
		let e1 = -d3 + d5 - d7 - (d7 >> 1);
		let e2 = d0 - d4;
		let e3 = d1 + d7 - d3 - (d3 >> 1);
		let e4 = (d2 >> 1) - d6;
		let e5 = -d1 + d7 + d5 + (d5 >> 1);
		let e6 = d2 + (d6 >> 1);
		let e7 = d3 + d5 + d1 + (d1 >> 1);
		let f0 = e0 + e6;
		let f1 = e1 + (e7 >> 2);
		let f2 = e2 + e4;
		let f3 = e3 + (e5 >> 2);
		let f4 = e2 - e4;
		let f5 = (e3 >> 2) - e5;
		let f6 = e0 - e6;
		let f7 = e7 - (e1 >> 2);
		[f0 + f7, f2 + f5, f4 + f3, f6 + f1, f6 - f1, f4 - f3, f2 - f5, f0 - f7]
	}

	/// [`add8x8`](super::add8x8), a row and a column at a time.
	pub fn add8x8(d: &[i32; 64], dst: &mut [u8], stride: usize) {
		let rows = d.as_chunks::<8>().0;
		let horizontal: [[i32; 8]; 8] = std::array::from_fn(|i| inverse8(rows[i]));
		for (x, _) in horizontal[0].iter().enumerate() {
			let column = std::array::from_fn(|y| horizontal[y][x]);
			for (y, sample) in inverse8(column).into_iter().enumerate() {
				let at = y * stride + x;
				dst[at] = (i32::from(dst[at]) + ((sample + 32) >> 6)).clamp(0, 255) as u8;
			}
		}
	}
}

#[cfg(any(
	all(target_arch = "aarch64", target_feature = "neon"),
	all(target_arch = "x86_64", target_feature = "sse2")
))]
mod simd;

#[cfg(test)]
mod test;
