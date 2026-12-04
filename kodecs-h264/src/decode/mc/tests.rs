use super::*;

/// xorshift64*, so the tests need no dependency and replay from a seed.
struct Rng(u64);

impl Rng {
	fn next(&mut self) -> u64 {
		self.0 ^= self.0 >> 12;
		self.0 ^= self.0 << 25;
		self.0 ^= self.0 >> 27;
		self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
	}

	fn below(&mut self, n: u64) -> u64 {
		self.next() % n
	}

	fn bytes(&mut self, n: usize) -> Vec<u8> {
		(0..n).map(|_| self.next() as u8).collect()
	}
}

/// Every kernel set this CPU runs.
fn isas() -> Vec<Kernels> {
	[Set::Scalar, Set::Intrinsics, Set::Asm]
		.into_iter()
		.filter_map(Kernels::new)
		.collect()
}

/// A plane holding `samples`, padded.
fn plane(samples: &[u8], width: usize, height: usize) -> Plane {
	let mut plane = Plane::new(width, height);
	for y in 0..height {
		let at = (y + PAD) * plane.stride + PAD;
		plane.data[at..at + width].copy_from_slice(&samples[y * width..][..width]);
	}
	plane.extend();
	plane
}

/// 8.4.2.2.1 read literally, sample by sample: every reference sample through Clip3 into the
/// picture (8-228, 8-229), then Table 8-12.
#[allow(clippy::too_many_arguments, reason = "the block, spelled out")]
fn reference(
	samples: &[u8],
	width: usize,
	height: usize,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mvx: i32,
	mvy: i32,
) -> Vec<u8> {
	let at = |x: i64, y: i64| {
		let x = x.clamp(0, width as i64 - 1) as usize;
		let y = y.clamp(0, height as i64 - 1) as usize;
		i32::from(samples[y * width + x])
	};
	let tap = |p: [i32; 6]| p[0] - 5 * p[1] + 20 * p[2] + 20 * p[3] - 5 * p[4] + p[5];
	let b1 = |x: i64, y: i64| tap([-2, -1, 0, 1, 2, 3].map(|d| at(x + d, y)));
	let h1 = |x: i64, y: i64| tap([-2, -1, 0, 1, 2, 3].map(|d| at(x, y + d)));
	let clip = |v: i32| v.clamp(0, 255);
	let half_b = |x: i64, y: i64| clip((b1(x, y) + 16) >> 5);
	let half_h = |x: i64, y: i64| clip((h1(x, y) + 16) >> 5);
	let half_j = |x: i64, y: i64| clip((tap([-2, -1, 0, 1, 2, 3].map(|d| b1(x, y + d))) + 512) >> 10);
	let avg = |a: i32, b: i32| (a + b + 1) >> 1;
	let (fx, fy) = (mvx & 3, mvy & 3);
	let mut out = vec![0; w * h];
	for by in 0..h {
		for bx in 0..w {
			let xi = (x + bx) as i64 + i64::from(mvx >> 2);
			let yi = (y + by) as i64 + i64::from(mvy >> 2);
			let g = at(xi, yi);
			let (b, hh, j) = (half_b(xi, yi), half_h(xi, yi), half_j(xi, yi));
			let s = half_b(xi, yi + 1);
			let m = half_h(xi + 1, yi);
			let v = match (fx, fy) {
				(0, 0) => g,
				(0, 1) => avg(g, hh),
				(0, 2) => hh,
				(0, 3) => avg(at(xi, yi + 1), hh),
				(1, 0) => avg(g, b),
				(1, 1) => avg(b, hh),
				(1, 2) => avg(hh, j),
				(1, 3) => avg(hh, s),
				(2, 0) => b,
				(2, 1) => avg(b, j),
				(2, 2) => j,
				(2, 3) => avg(j, s),
				(3, 0) => avg(at(xi + 1, yi), b),
				(3, 1) => avg(b, m),
				(3, 2) => avg(j, m),
				_ => avg(m, s),
			};
			out[by * w + bx] = v as u8;
		}
	}
	out
}

/// Each SIMD kernel matches its scalar twin, over random samples and block heights.
#[test]
fn kernels_match_scalar() {
	let mut rng = Rng(0x5eed);
	let (stride, rows) = (48, 40);
	for _ in 0..2000 {
		let src = rng.bytes(stride * rows);
		let h = [4, 8, 16][rng.below(3) as usize];
		let origin = rng.below((stride * (rows - h - 5) - 21) as u64) as usize;
		for kind in [Filter::Copy, Filter::H, Filter::V, Filter::Hv] {
			let mut want = vec![0; 256];
			filter(
				&Kernels::new(Set::Scalar).unwrap(),
				kind,
				&mut want,
				16,
				&src,
				origin,
				stride,
				16,
				h,
			);
			for isa in isas() {
				let mut got = vec![0; 256];
				filter(&isa, kind, &mut got, 16, &src, origin, stride, 16, h);
				assert_eq!(got, want, "{:?} {kind:?} h={h} origin={origin}", isa.set());
			}
		}
	}
}

/// Prediction matches 8.4.2.2.1 read literally, for vectors inside, across, and far outside the
/// picture, and every block size, with each kernel set.
#[test]
fn predict_matches_spec() {
	let mut rng = Rng(0xb10c);
	for round in 0..3000 {
		let width = 16 + rng.below(80) as usize;
		let height = 16 + rng.below(80) as usize;
		let samples = rng.bytes(width * height);
		let plane = plane(&samples, width, height);
		let (w, h) = ([4, 8, 16][rng.below(3) as usize], [4, 8, 16][rng.below(3) as usize]);
		let x = rng.below((width - w + 1) as u64) as usize;
		let y = rng.below((height - h + 1) as u64) as usize;
		let range = [16, 256, 4096, 1 << 31][round % 4];
		let mv = |rng: &mut Rng| {
			if range == 1 << 31 {
				rng.next() as i32
			} else {
				rng.below(2 * range) as i32 - range as i32
			}
		};
		let (mvx, mvy) = (mv(&mut rng), mv(&mut rng));
		let want = reference(&samples, width, height, x, y, w, h, mvx, mvy);
		for isa in isas() {
			let mut got = vec![0; w * h];
			predict(&isa, &mut got, w, &plane, x, y, w, h, mvx, mvy);
			assert_eq!(
				got,
				want,
				"{:?} {width}x{height} block {w}x{h} at ({x}, {y}) mv ({mvx}, {mvy})",
				isa.set()
			);
		}
	}
}

/// Verus checks the contract only at this crate's calls: a call it never saw panics instead.
#[test]
#[should_panic(expected = "outside the kernels' contract")]
fn filter_refuses_a_short_destination() {
	let src = vec![0u8; 64 * 64];
	let mut dst = [0u8; 16];
	filter(&Kernels::detect(), Filter::Hv, &mut dst, 16, &src, 0, 64, 16, 16);
}
