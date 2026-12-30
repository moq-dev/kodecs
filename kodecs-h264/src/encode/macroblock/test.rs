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
