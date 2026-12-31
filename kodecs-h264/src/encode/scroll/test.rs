use super::*;
use crate::encode::kernels;
use crate::rng::Rng;

/// Every displacement along an axis that stays inside the picture and within reach comes once, with a
/// bound its SAD isn't under, at the picture's edges and in its middle, on noise and on the
/// furthest samples apart.
#[test]
fn bounds_every_displacement() {
	let mut rng = Rng::new(1);
	let (width, height) = (320, 304);
	for extreme in [false, true] {
		let mut sample = || {
			let sample = rng.next() as u8;
			if extreme { sample >> 7 } else { sample }
		};
		let mut plane = Plane::allocate(width, height).unwrap();
		for row in 0..height {
			// Whole rows at an extreme differ the most a sum can.
			let level = sample();
			for x in 0..width {
				let noise = sample();
				plane.data[(row + PAD) * plane.stride + PAD + x] = if extreme { 255 * level } else { noise };
			}
		}
		let runs = Runs::new(&plane);
		let src: Vec<u8> = (0..256).map(|_| if extreme { 0 } else { sample() }).collect();
		let src = Block { data: &src, stride: 16 };
		for (x, y) in [(0, 0), (width - 16, height - 16), (160, 144), (16, 272)] {
			let mut found = Vec::new();
			runs.bounds(src, (x, y), |mv, bound| {
				let [px, py] = [x as i32 + mv[0], y as i32 + mv[1]];
				let pred = Block {
					data: &plane.data[(py as usize + PAD) * plane.stride + px as usize + PAD..],
					stride: plane.stride,
				};
				let sad: u32 = kernels::sads(src, pred).iter().sum();
				assert!(bound <= sad, "{mv:?}: a SAD of {sad} under {bound}");
				if extreme && mv[0] == 0 {
					assert_eq!(bound, sad, "{mv:?}: flat rows' sums differ as their samples do");
				}
				found.push(mv);
			});
			let reach = REACH as i32;
			let mut want: Vec<[i32; 2]> = (-reach..=reach)
				.filter(|&d| d != 0)
				.flat_map(|d| [[d, 0], [0, d]])
				.filter(|mv| {
					let [px, py] = [x as i32 + mv[0], y as i32 + mv[1]];
					(0..=width as i32 - 16).contains(&px) && (0..=height as i32 - 16).contains(&py)
				})
				.collect();
			found.sort();
			want.sort();
			assert!(found == want, "at ({x}, {y})");
		}
	}
}

/// The least bound finds where a block came from exactly.
#[test]
fn finds_the_source() {
	let mut rng = Rng::new(2);
	let (width, height) = (320, 304);
	let mut plane = Plane::allocate(width, height).unwrap();
	for row in 0..height {
		for x in 0..width {
			plane.data[(row + PAD) * plane.stride + PAD + x] = rng.next() as u8;
		}
	}
	let mut scroll = Scroll::default();
	let flat = Plane::allocate(width, height).unwrap();
	let block = Block {
		data: &flat.data,
		stride: flat.stride,
	};
	assert_eq!(
		scroll.nearest(&flat, block, (160, 144)).map(|(bound, _)| bound),
		Some(0)
	);
	scroll.reset();
	let (x, y) = (160, 144);
	for mv in [[0, 1], [0, -128], [0, 128], [-128, 0], [128, 0], [37, 0]] {
		let [px, py] = [x as i32 + mv[0], y as i32 + mv[1]].map(|v| v as usize + PAD);
		let src = Block {
			data: &plane.data[py * plane.stride + px..],
			stride: plane.stride,
		};
		assert_eq!(scroll.nearest(&plane, src, (x, y)), Some((0, mv)));
	}
}
