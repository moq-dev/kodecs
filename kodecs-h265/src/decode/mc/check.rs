//! Compares the kernels of inter prediction with their scalar twins. The tests, the fuzz target and `examples/parity.rs`, which runs on
//! bare WebAssembly, share it.

use super::*;

/// How far apart the rows of an interpolated block are, and the sizes of the buffers.
const PITCH: usize = 64;
const AREA: usize = 64 * 64;
const TALL_AREA: usize = 71 * 64;

/// The width and height of each prediction block: of coding units of 8 to 64 samples, whole, halved, quartered, or divided 1 to 3
/// (tables 7-10 and 7-11).
pub fn shapes() -> Vec<(usize, usize)> {
	let mut all = Vec::new();
	for size in [8, 16, 32, 64] {
		let (half, quarter) = (size / 2, size / 4);
		all.extend([(size, size), (size, half), (half, size)]);
		if size > 8 {
			all.extend([(half, half), (size, quarter), (size, 3 * quarter)]);
			all.extend([(quarter, size), (3 * quarter, size)]);
		}
	}
	all
}

/// Where a test places a buffer, which a fuzz target does next to a guard page.
pub trait Memory {
	/// Copies `bytes` to where touching the byte just before them (`at_start`), or just after them, faults, and returns them there.
	fn place(&mut self, bytes: &[u8], at_start: bool) -> &mut [u8];
}

/// Exact-length vectors: a sanitizer, if any, flags accesses outside them.
pub struct Exact(pub Vec<u8>);

impl Memory for Exact {
	fn place(&mut self, bytes: &[u8], _at_start: bool) -> &mut [u8] {
		self.0 = bytes.to_vec();
		&mut self.0
	}
}

/// A block of luma, with that of chroma for half as many samples.
#[derive(Debug, Clone, Copy)]
pub struct Case {
	pub width: usize,
	pub height: usize,
	/// In eighths, of which luma takes the lowest 2 bits as quarters.
	pub across: u8,
	pub down: u8,
	/// How much longer the rows of the source and of the destination are than they have to be.
	pub src_pad: usize,
	pub dst_pad: usize,
	pub weights: [Weight; 2],
	/// From 6 to 13.
	pub denominator: u32,
}

/// Predicts a block of each component from two places of a source that repeats `samples`, with each way to weigh it.
pub fn block<M: Memory>(case: Case, samples: &[u8], memory: &mut [M; 2]) {
	let [dst_memory, src_memory] = memory;
	for chroma_block in [false, true] {
		let (width, height, size, reach) = if chroma_block {
			(case.width / 2, case.height / 2, 32, 3)
		} else {
			(case.width, case.height, 64, 7)
		};
		let (across, down) = if chroma_block {
			(case.across & 7, case.down & 7)
		} else {
			(case.across & 3, case.down & 3)
		};
		let stride = size + reach + case.src_pad;
		// Exactly what the kernels say that they read of.
		let len = (height + reach) * stride + size + reach;
		let mut wanted = [vec![0_i16; AREA], vec![0; AREA]];
		let mut rows = vec![0_i16; TALL_AREA];
		let area = Area {
			stride,
			at: 0,
			width,
			height,
		};
		let mut given = wanted.clone();
		let mut src0 = Vec::new();
		for (index, (wanted, given)) in wanted.iter_mut().zip(&mut given).enumerate() {
			let src: Vec<u8> = samples.iter().copied().cycle().skip(index * 5).take(len).collect();
			if index == 0 {
				src0 = src.clone();
			}
			let run = if chroma_block { scalar_chroma } else { scalar_luma };
			assert!(run(wanted, &src, area, across, down), "{case:?}");
			for start in [false, true] {
				let src = src_memory.place(&src, start);
				let run = if chroma_block { chroma } else { luma };
				assert!(run(given, &mut rows, src, area, across, down), "{case:?}");
				for y in 0..height {
					let row = y * PITCH..y * PITCH + width;
					assert_eq!(
						given[row.clone()],
						wanted[row],
						"row {y} of {case:?}, chroma {chroma_block}"
					);
				}
			}
		}
		let stride = width + case.dst_pad;
		let blank: Vec<u8> = (0..(height - 1) * stride + width).map(|at| at as u8 ^ 0x5a).collect();
		for bi in [false, true] {
			for weights in [None, Some(case.weights)] {
				let [first, second] = &wanted;
				let mut want = blank.clone();
				assert!(scalar_blend(
					&mut want,
					0,
					stride,
					width,
					height,
					first,
					second,
					weights,
					bi,
					case.denominator
				));
				for start in [false, true] {
					let dst = dst_memory.place(&blank, start);
					let done = match weights {
						None => average(dst, 0, stride, width, height, first, second, bi),
						Some(weights) => weigh(
							dst,
							0,
							stride,
							width,
							height,
							first,
							second,
							weights,
							bi,
							case.denominator,
						),
					};
					assert!(done, "{case:?}");
					assert_eq!(dst, want, "{case:?}, chroma {chroma_block}, bi {bi}, {weights:?}");
					if !bi && weights.is_none() {
						let dst = dst_memory.place(&blank, start);
						let src = src_memory.place(&src0, start);
						let done = if chroma_block {
							chroma_direct(dst, 0, stride, &mut rows, src, area, across, down)
						} else {
							luma_direct(dst, 0, stride, &mut rows, src, area, across, down)
						};
						assert!(done, "direct {case:?}");
						assert_eq!(dst, want, "direct {case:?}, chroma {chroma_block}");
					}
				}
			}
		}
	}
}

/// `len` samples, in rows `stride` apart, whose first block has the largest luma sum halfway across and down, or the smallest.
pub fn extreme(stride: usize, len: usize, is_high: bool) -> Vec<u8> {
	/// Which taps of (8-229) are positive.
	const POSITIVE: [bool; 8] = [false, true, false, true, true, false, true, false];
	(0..len)
		.map(|at| {
			let alike = POSITIVE[at / stride % 8] == POSITIVE[at % stride % 8];
			if alike == is_high { 255 } else { 0 }
		})
		.collect()
}

/// Every shape at every fraction, over samples that are noise and extremes.
pub fn sweep() {
	for (width, height) in shapes() {
		for is_high in [false, true] {
			let case = Case {
				width,
				height,
				across: 2,
				down: 2,
				src_pad: 0,
				dst_pad: 0,
				weights: [Weight { weight: 64, offset: 0 }; 2],
				denominator: 6,
			};
			// `block` has the rows of luma 71 apart.
			let samples = extreme(71, 71 * 72, is_high);
			block(case, &samples, &mut [Exact(Vec::new()), Exact(Vec::new())]);
		}
	}
	let mut state = 265_u32;
	let mut next = || {
		state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		state >> 16
	};
	for (width, height) in shapes() {
		for fraction in 0..64 {
			let weight = |value: u32, offset: u32| Weight {
				// `ChromaWeightLX` and `o` at their limits, and between them.
				weight: [-128, 255, 64, (value % 384) as i16 - 128][(value >> 9) as usize % 4],
				offset: [-128, 127, 0, (offset % 256) as i16 - 128][(offset >> 9) as usize % 4],
			};
			let case = Case {
				width,
				height,
				across: fraction & 7,
				down: fraction >> 3,
				src_pad: next() as usize % 9,
				dst_pad: next() as usize % 9,
				weights: [weight(next(), next()), weight(next(), next())],
				denominator: 6 + next() % 8,
			};
			let samples: Vec<u8> = (0..1021)
				.map(|_| match next() {
					it if it % 3 == 0 => 0,
					it if it % 3 == 1 => 255,
					it => (it >> 4) as u8,
				})
				.collect();
			block(case, &samples, &mut [Exact(Vec::new()), Exact(Vec::new())]);
		}
	}
}
