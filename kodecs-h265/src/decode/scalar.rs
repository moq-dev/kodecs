//! Intra prediction and residuals as the specification writes them, one sample at a time, to check the Rattle kernels against.

use super::Kind;
use crate::ScalingLists;

/// The neighbours of a block of `n` samples, each if it is available: those to the left from the bottom, the corner at `2 * n`, and
/// those above from the left.
pub fn predict(line: &[Option<u8>], mode: u8, luma: bool, strong: bool) -> Vec<u8> {
	let n = line.len() / 4;
	// Each that is missing takes the one before it, and those before the first take that (8.4.4.2.2).
	let mut last = line.iter().copied().find_map(|it| it).unwrap_or(128);
	let mut p: Vec<i32> = line
		.iter()
		.map(|it| {
			last = it.unwrap_or(last);
			last.into()
		})
		.collect();
	let corner = 2 * n;
	let distance = mode.abs_diff(26).min(mode.abs_diff(10));
	let threshold = match n {
		8 => 7,
		16 => 1,
		_ => 0,
	};
	// 8.4.4.2.3. Planar is far from both.
	if luma && mode != 1 && n != 4 && distance > threshold {
		let flat = |end: usize, middle: usize| (p[corner] + p[end] - 2 * p[middle]).abs() < 8;
		let strong = strong && n == 32 && flat(4 * n, 3 * n) && flat(0, n);
		p = (0..=4 * n)
			.map(|at| {
				let end = if at < corner { 0 } else { 4 * n };
				if at == 0 || at == 4 * n {
					p[at]
				} else if strong {
					let away = at.abs_diff(corner) as i32;
					((64 - away) * p[corner] + away * p[end] + 32) >> 6
				} else {
					(p[at - 1] + 2 * p[at] + p[at + 1] + 2) >> 2
				}
			})
			.collect();
	}
	let left = |y: usize| p[corner - 1 - y];
	let above = |x: usize| p[corner + 1 + x];
	let log2 = n.trailing_zeros();
	let mut out = vec![0; n * n];
	match mode {
		0 => {
			for (index, out) in out.iter_mut().enumerate() {
				let (x, y) = (index % n, index / n);
				let sum = (n - 1 - x) as i32 * left(y)
					+ (x + 1) as i32 * above(n)
					+ (n - 1 - y) as i32 * above(x)
					+ (y + 1) as i32 * left(n);
				*out = (sum + n as i32) >> (log2 + 1);
			}
		}
		1 => {
			let sum: i32 = (0..n).map(|at| left(at) + above(at)).sum();
			let dc = (sum + n as i32) >> (log2 + 1);
			out.fill(dc);
			if luma && n < 32 {
				for at in 1..n {
					out[at] = (above(at) + 3 * dc + 2) >> 2;
					out[at * n] = (left(at) + 3 * dc + 2) >> 2;
				}
				out[0] = (left(0) + 2 * dc + above(0) + 2) >> 2;
			}
		}
		_ => {
			// The horizontal modes are the vertical ones with the axes swapped.
			let vertical = mode >= 18;
			let away = if vertical {
				i32::from(mode) - 26
			} else {
				10 - i32::from(mode)
			};
			let angle = away.signum() * [0, 2, 5, 9, 13, 17, 21, 26, 32][away.unsigned_abs() as usize];
			let (main, side): (&dyn Fn(usize) -> i32, &dyn Fn(usize) -> i32) =
				if vertical { (&above, &left) } else { (&left, &above) };
			let reference = |at: i32| -> i32 {
				match at {
					0 => p[corner],
					1.. => main(at as usize - 1),
					// 8-54 and 8-62, by table 8-6.
					_ => {
						let inverse = match angle {
							-2 => -4096,
							-5 => -1638,
							-9 => -910,
							-13 => -630,
							-17 => -482,
							-21 => -390,
							-26 => -315,
							_ => -256,
						};
						side((((at * inverse + 128) >> 8) - 1) as usize)
					}
				}
			};
			for along in 0..n {
				let position = (along as i32 + 1) * angle;
				let (whole, part) = (position >> 5, position & 31);
				for across in 0..n {
					let at = across as i32 + whole + 1;
					let mut sample = reference(at);
					if part != 0 {
						sample = ((32 - part) * sample + part * reference(at + 1) + 16) >> 5;
					}
					if angle == 0 && luma && n < 32 && across == 0 {
						sample = (main(0) + ((side(along) - p[corner]) >> 1)).clamp(0, 255);
					}
					out[if vertical {
						along * n + across
					} else {
						across * n + along
					}] = sample;
				}
			}
		}
	}
	out.into_iter().map(|it| it as u8).collect()
}

/// A coefficient of a level (8-309).
pub fn scaled(level: i16, factor: u8, qp: u8, log2_size: u32) -> i16 {
	let shift = log2_size + 3;
	let scale = [40_i64, 45, 51, 57, 64, 72][usize::from(qp % 6)] << (qp / 6);
	let scaled = (i64::from(level) * i64::from(factor) * scale + (1 << (shift - 1))) >> shift;
	scaled.clamp(-32768, 32767) as i16
}

/// The residual of `n` rows of coefficients (8.6.2).
pub fn residual(d: &[i16], n: usize, kind: Kind) -> Vec<i32> {
	let d: Vec<i32> = d.iter().map(|&it| it.into()).collect();
	let r: Vec<i32> = match kind {
		Kind::Bypass => return d,
		Kind::Skip => d.iter().map(|&it| it << 7).collect(),
		Kind::Cosine | Kind::Sine => {
			let sine = kind == Kind::Sine;
			let columns: Vec<i32> = (0..n * n)
				.map(|index| {
					let (x, y) = (index % n, index / n);
					let sum: i32 = (0..n).map(|at| basis(n, sine, at, y) * d[at * n + x]).sum();
					((sum + 64) >> 7).clamp(-32768, 32767)
				})
				.collect();
			(0..n * n)
				.map(|index| {
					let (x, y) = (index % n, index / n);
					(0..n).map(|at| basis(n, sine, at, x) * columns[y * n + at]).sum()
				})
				.collect()
		}
	};
	r.iter().map(|&it| (it + (1 << 11)) >> 12).collect()
}

/// `transMatrix` (8.6.4.2) of a frequency at a sample.
fn basis(n: usize, sine: bool, frequency: usize, at: usize) -> i32 {
	if sine {
		return [
			[29, 55, 74, 84],
			[74, 74, 0, -74],
			[84, -29, -74, 55],
			[55, -84, 74, -29],
		][frequency][at];
	}
	/// The cosines of a quarter turn in 32 steps, as the first column of the matrix rounds them.
	const COSINES: [i32; 33] = [
		64, 90, 90, 90, 89, 88, 87, 85, 83, 82, 80, 78, 75, 73, 70, 67, 64, 61, 57, 54, 50, 46, 43, 38, 36, 31, 25, 22,
		18, 13, 9, 4, 0,
	];
	let angle = (2 * at + 1) * frequency * (32 / n) % 128;
	let angle = if angle > 64 { 128 - angle } else { angle };
	if angle > 32 {
		-COSINES[64 - angle]
	} else {
		COSINES[angle]
	}
}

/// `ScalingFactor` (7.4.5).
pub fn factor(lists: &ScalingLists, n: usize, matrix: usize, x: usize, y: usize) -> u8 {
	let (list, dc, ratio): (&[u8], _, _) = match n {
		4 => (&lists.scaling_list_4x4[matrix], None, 1),
		8 => (&lists.scaling_list_8x8[matrix], None, 1),
		16 => (
			&lists.scaling_list_16x16[matrix],
			Some(lists.scaling_list_dc_coef_minus8_16x16[matrix]),
			2,
		),
		_ => (
			&lists.scaling_list_32x32[matrix],
			Some(lists.scaling_list_dc_coef_minus8_32x32[matrix]),
			4,
		),
	};
	if let (0, 0, Some(dc)) = (x, y, dc) {
		return (dc + 8) as u8;
	}
	let (x, y, n) = (x / ratio, y / ratio, n / ratio);
	// The place in the up-right diagonal scan (6.5.3): after all shorter diagonals, from the bottom left.
	let place = (0..n * n)
		.filter(|at| {
			let (other_x, other_y) = (at % n, at / n);
			(other_x + other_y, other_x) < (x + y, x)
		})
		.count();
	list[place]
}
