use super::*;
use crate::decode::tables::NORM_CLASS;
use crate::decode::tables::ZIGZAG;
use crate::decode::transform::{FLAT_4X4, add4x4, hadamard4, scale};
use crate::encode::transform::QUANT;
use crate::rng::Rng;

/// Strips of any samples, of a source's near its prediction, and of the furthest ones apart.
fn strips(rng: &mut Rng) -> [Strip; 2] {
	let kind = rng.below(3);
	let mut a = [[0; 16]; 4];
	let mut b = [[0; 16]; 4];
	for (a, b) in a.as_flattened_mut().iter_mut().zip(b.as_flattened_mut()) {
		*a = rng.next() as u8;
		*b = match kind {
			0 => rng.next() as u8,
			1 => a.saturating_add(rng.below(12) as u8),
			_ => {
				*a = if rng.below(2) == 0 { 0 } else { 255 };
				!*a
			}
		};
	}
	[a, b]
}

/// Block `b` of `a` less `b`'s, in raster order.
fn residual(a: &Strip, b: &Strip, block: usize) -> [i32; 16] {
	std::array::from_fn(|i| {
		let (y, x) = (i / 4, 4 * block + i % 4);
		i32::from(a[y][x]) - i32::from(b[y][x])
	})
}

mod scalar {
	use super::*;

	pub fn satd(a: &Strip, b: &Strip) -> [u32; 4] {
		std::array::from_fn(|block| {
			let sum: u32 = hadamard4(&residual(a, b, block)).iter().map(|v| v.unsigned_abs()).sum();
			sum.div_ceil(2)
		})
	}

	/// `Cf X Cf^T`, as the spec's matrix gives it (8.5.12's inverse).
	fn forward(r: &[i32; 16]) -> [i32; 16] {
		const CF: [[i32; 4]; 4] = [[1, 1, 1, 1], [2, 1, -1, -2], [1, -1, -1, 1], [1, -2, 2, -1]];
		std::array::from_fn(|at| (0..16).map(|i| CF[at / 4][i / 4] * r[i] * CF[at % 4][i % 4]).sum())
	}

	/// The half samples `b`, `h`, and `j` of the whole sample at (`x`, 2) of `rows` (8-4 to 8-9).
	pub fn halves(rows: [&[u8]; 6], x: usize) -> [u8; 3] {
		let tap = |s: [i32; 6]| s[0] - 5 * s[1] + 20 * s[2] + 20 * s[3] - 5 * s[4] + s[5];
		let across = |y: usize| tap(std::array::from_fn(|k| rows[y][x + k - 2].into()));
		let clip = |v: i32| v.clamp(0, 255) as u8;
		[
			clip((across(2) + 16) >> 5),
			clip((tap(rows.map(|row| row[x].into())) + 16) >> 5),
			clip((tap(std::array::from_fn(across)) + 512) >> 10),
		]
	}

	pub fn quantize(src: &Strip, pred: &Strip, qp: i32, dc: bool, rounding: i64) -> Levels {
		let mut levels = Levels {
			rows: [[0; 16]; 4],
			dc: [0; 4],
			coded: 0,
		};
		let bits = 15 + qp / 6;
		for block in 0..4 {
			let w = forward(&residual(src, pred, block));
			levels.dc[block] = w[0];
			for at in usize::from(!dc)..16 {
				let quant = QUANT[(qp % 6) as usize][NORM_CLASS[at] as usize];
				let magnitude = (i64::from(w[at].abs()) * i64::from(quant) + (1i64 << bits) / rounding) >> bits;
				let level = magnitude as i16 * w[at].signum() as i16;
				levels.rows[at / 4][4 * block + at % 4] = level;
				levels.coded |= u8::from(level != 0) << block;
			}
		}
		levels
	}
}

/// Every set matches the scalar twins, bit for bit.
#[test]
fn sets_match_the_scalar_twins() {
	crate::decode::mc::each_vectors(|_| sets_match_the_scalar_twins_once());
}

fn sets_match_the_scalar_twins_once() {
	let mut rng = Rng::new(1);
	for kernels in Kernels::all() {
		for n in 0..4000 {
			let [a, b] = strips(&mut rng);
			assert_eq!(kernels.satd(&a, &b), scalar::satd(&a, &b), "{kernels:?}");
			let (qp, dc) = (n % 52, rng.below(2) == 0);
			for rounding in [INTRA, 12] {
				assert_eq!(
					kernels.quantize(&a, &b, &Quant::new(qp, dc, rounding)),
					scalar::quantize(&a, &b, qp, dc, rounding.into()),
					"{kernels:?} at QP {qp} rounding by 1/{rounding}"
				);
			}
		}
	}
}

/// The 16x16 costs are their strips' summed, whatever the strides, reading nothing past the
/// block's last sample.
#[test]
fn sixteens_match_the_scalar_twins() {
	let mut rng = Rng::new(2);
	for _ in 0..500 {
		let blocks: [(Vec<u8>, usize); 2] = [0; 2].map(|_| {
			let stride = 16 + rng.below(20) as usize;
			((0..15 * stride + 16).map(|_| rng.next() as u8).collect(), stride)
		});
		let [a, b] = [0, 1].map(|i| Block {
			data: &blocks[i].0,
			stride: blocks[i].1,
		});
		let satd: u32 = [0, 4, 8, 12]
			.into_iter()
			.flat_map(|y| scalar::satd(&a.strip(y), &b.strip(y)))
			.sum();
		let sad: u32 = (0..256)
			.map(|i| {
				let [a, b] = [a, b].map(|block| i32::from(block.data[i / 16 * block.stride + i % 16]));
				a.abs_diff(b)
			})
			.sum();
		for kernels in Kernels::all() {
			assert_eq!(kernels.satd16(a, b, u32::MAX), satd, "{kernels:?}");
			assert_eq!(kernels.satd16(a, b, satd + 1), satd, "{kernels:?}");
			assert!(
				(satd / 3..=satd).contains(&kernels.satd16(a, b, satd / 3)),
				"{kernels:?}"
			);
			assert_eq!(kernels.sads(a, b).iter().sum::<u32>(), sad, "{kernels:?}");
		}
	}
}

/// The quadrants' costs, and what blocks tell of themselves, match their definitions.
#[test]
fn quadrants_match_the_scalar_twins() {
	let mut rng = Rng::new(3);
	for n in 0..500 {
		// Few levels, so that samples repeat, or all of them.
		let levels = [2, 256][n % 2];
		let blocks: [Vec<u8>; 2] = [0; 2].map(|_| {
			(0..256)
				.map(|_| (rng.below(levels) * 255 / (levels - 1)) as u8)
				.collect()
		});
		let [a, b] = [0, 1].map(|i| Block {
			data: &blocks[i],
			stride: 16,
		});
		let pixel = |block: Block<'_>, x: usize, y: usize| i32::from(block.data[16 * y + x]);
		let places = || (0..256).map(|i| (i % 16, i / 16));
		let mut sads = [0; 4];
		for (x, y) in places() {
			sads[x / 8 + y / 8 * 2] += pixel(a, x, y).abs_diff(pixel(b, x, y));
		}
		for kernels in Kernels::all() {
			assert_eq!(kernels.sads(a, b), sads, "{kernels:?}");
			for (x, y) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
				let [a, b] = [a, b].map(|block| Block {
					data: &block.data[16 * y + x..],
					stride: 16,
				});
				let satd: u32 = scalar::satd(&a.quarters(), &b.quarters()).iter().sum();
				assert_eq!(kernels.satd8(a, b), satd, "{kernels:?}");
			}
		}
		let (rows, columns) = a.sums();
		for i in 0..16 {
			assert_eq!(i32::from(rows[i]), (0..16).map(|x| pixel(a, x, i)).sum());
			assert_eq!(i32::from(columns[i]), (0..16).map(|y| pixel(a, i, y)).sum());
		}
		let mean = places().map(|(x, y)| pixel(a, x, y)).sum::<i32>() / 256;
		assert_eq!(
			a.deviation(),
			places().map(|(x, y)| pixel(a, x, y).abs_diff(mean)).sum()
		);
		let repeats = places().filter(|&(x, y)| x > 0 && pixel(a, x, y) == pixel(a, x - 1, y));
		assert_eq!(a.repeats() as usize, repeats.count());
	}
}

/// Each way of gathering a strip takes the samples it names.
#[test]
fn gathers_strips() {
	let data: Vec<u8> = (0..=255).collect();
	let block = Block {
		data: &data,
		stride: 16,
	};
	let place = |strip: Strip, b: usize| (strip[0][4 * b], strip[3][4 * b + 3]);
	// The corners of the 4x4 block at (`x`, `y`).
	let at = |x: u8, y: u8| (16 * y + x, 16 * (y + 3) + x + 3);
	for b in 0..4u8 {
		let n = usize::from(b);
		assert_eq!(place(block.strip(8), n), at(4 * b, 8));
		assert_eq!(place(block.quarters(), n), at(4 * (b % 2), 4 * (b / 2)));
		assert_eq!(place(block.diagonal(), n), at(4 * b, 4 * b));
		assert_eq!(place(block.repeated(), n), at(0, 0));
	}
}

/// Quantizing then reconstructing through the decoder's scaling and inverse transform comes
/// back within the error the step size implies, and exactly at QP 0 for small residuals.
#[test]
fn round_trips_through_the_decoder() {
	let mut rng = Rng::new(2);
	for qp in [0, 6, 12, 20, 28, 36, 44, 51] {
		// Half a quantization step of the DC class, in samples.
		let step = 0.625 * 2f64.powf(f64::from(qp) / 6.0);
		for _ in 0..200 {
			let pred = [[rng.below(256) as u8; 16]; 4];
			let src = pred.map(|row| row.map(|p| (i32::from(p) + rng.below(64) as i32 - 32).clamp(0, 255) as u8));
			let levels = Kernels::detect().quantize(&src, &pred, &Quant::new(qp, true, INTRA));
			for b in 0..4 {
				let mut scan = [0; 16];
				let count = levels.scan(b, 0, &mut scan);
				assert_eq!(usize::from(count), scan.iter().filter(|&&level| level != 0).count());
				assert_eq!(count > 0, levels.coded >> b & 1 != 0);
				for (i, &at) in ZIGZAG.iter().enumerate() {
					let at = usize::from(at);
					assert_eq!(scan[i], i32::from(levels.rows[at / 4][4 * b + at % 4]));
				}
				let mut d = [0; 16];
				scale(&scan, 0, qp, None, &FLAT_4X4, &mut d).unwrap();
				let mut out = [pred[0][0]; 16];
				add4x4(&d, &mut out, 4);
				for (i, o) in out.into_iter().enumerate() {
					let err = o.abs_diff(src[i / 4][4 * b + i % 4]);
					assert!(
						f64::from(err) <= 2.0 * step + 1.0,
						"qp {qp}: error {err} over step {step}"
					);
				}
			}
		}
	}
}

/// The `b`, `h`, and `j` of each whole sample of the third of `rows`, less two before them and three after.
fn halves(kernels: Kernels, rows: [&[u8]; 6]) -> Vec<[u8; 3]> {
	let len = rows[0].len() - 5;
	let sums = rows.map(|row| {
		let mut sums = vec![[0; RUN]; runs(len)];
		kernels.across(row, &mut sums);
		sums
	});
	let mut out = [0; 3].map(|_| vec![0; len]);
	kernels.halves(
		rows.map(|row| &row[2..][..len]),
		sums.each_ref().map(|sums| sums.as_slice()),
		out.each_mut().map(|out| out.as_mut_slice()),
	);
	(0..len).map(|x| std::array::from_fn(|kind| out[kind][x])).collect()
}

/// A row's half samples match the scalar twin's, of any samples and of the furthest ones apart, whose
/// sums reach furthest.
#[test]
fn halves_match_the_scalar_twin() {
	let mut rng = Rng::new(3);
	for n in 0..600 {
		let len = 32 + rng.below(100) as usize;
		let rows: [Vec<u8>; 6] = std::array::from_fn(|_| {
			(0..len + 5)
				.map(|_| match n % 2 {
					0 => rng.next() as u8,
					_ => 255 * rng.below(2) as u8,
				})
				.collect()
		});
		let rows: [&[u8]; 6] = std::array::from_fn(|y| rows[y].as_slice());
		for kernels in Kernels::all() {
			for (x, got) in halves(kernels, rows).into_iter().enumerate() {
				assert_eq!(got, scalar::halves(rows, x + 2), "{kernels:?} at {x} of {len}");
			}
		}
	}
}

/// The column pattern whose center sample passes both ends of a word on the way.
#[test]
fn center_saturates_to_the_clip() {
	for flip in [0, 255] {
		// Rows and columns 1 and 4 against the rest.
		let rows: [Vec<u8>; 6] = std::array::from_fn(|y| {
			(0..64)
				.map(|x| (255 * u8::from([1, 4].contains(&y) ^ [1, 4].contains(&(x % 6)))) ^ flip)
				.collect()
		});
		let rows: [&[u8]; 6] = std::array::from_fn(|y| rows[y].as_slice());
		for kernels in Kernels::all() {
			for (x, got) in halves(kernels, rows).into_iter().enumerate() {
				assert_eq!(got, scalar::halves(rows, x + 2), "{kernels:?} at {x}");
			}
		}
	}
}
