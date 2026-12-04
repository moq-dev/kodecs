//! The `kernels` fuzz target's body: each SIMD and assembly kernel against its scalar twin, on
//! buffers exactly as long as the memory contract allows, so a sanitizer flags any read or
//! write a byte outside it.

use super::{Filter, Kernels, Set, filter};

/// The kernel sets to check against the scalar twins: every SIMD set this CPU runs, at least one.
fn sets() -> Vec<Kernels> {
	let sets: Vec<_> = [Set::Intrinsics, Set::Asm]
		.into_iter()
		.filter_map(Kernels::new)
		.collect();
	assert!(
		!sets.is_empty(),
		"no SIMD kernels run on this CPU, so there is nothing to compare"
	);
	sets
}

/// Runs one 16-wide kernel, or the average, on fuzzed samples, geometry, and strides, and
/// checks that each SIMD set writes exactly what the scalar twin does, leaving the bytes between
/// rows alone.
///
/// The first byte picks the kernel, the second the height, the next two pad each stride past
/// its minimum, the fifth fills `dst` beforehand, and the rest are the samples, repeated.
pub fn kernels(data: &[u8]) {
	let sets = sets();
	let [op, h, src_pad, dst_pad, fill, samples @ ..] = data else {
		return;
	};
	let h = usize::from(h % 16) + 1;
	let dst_stride = 16 + usize::from(dst_pad % 32);
	let mut samples = samples.iter().copied().chain(core::iter::repeat(0)).cycle();
	let mut take = |len: usize| -> Vec<u8> { samples.by_ref().take(len).collect() };
	// The last row needs only its 16 bytes.
	let dst_len = (h - 1) * dst_stride + 16;
	let scalar = Kernels::new(Set::Scalar).expect("the scalar kernels run everywhere");

	let kind = match op % 5 {
		0 => Filter::Copy,
		1 => Filter::H,
		2 => Filter::V,
		3 => Filter::Hv,
		_ => {
			// `h` rows of 16, packed: the average's whole contract.
			let (a, b) = (take(16 * h), take(16 * h));
			let mut want = vec![*fill; dst_len];
			scalar.blend(&mut want, dst_stride, &a, &b, 16, h);
			for set in &sets {
				let mut got = vec![*fill; dst_len];
				set.blend(&mut got, dst_stride, &a, &b, 16, h);
				assert_eq!(got, want, "{:?} average, h {h}", set.set);
			}
			return;
		}
	};
	// The footprint starts at `src[0]` and ends at its last byte: `h + 5` rows of 21, the last
	// row's 21 ending the slice.
	let src_stride = 21 + usize::from(src_pad % 32);
	let src = take((h + 4) * src_stride + 21);
	let mut want = vec![*fill; dst_len];
	filter(&scalar, kind, &mut want, dst_stride, &src, 0, src_stride, 16, h);
	for set in &sets {
		let mut got = vec![*fill; dst_len];
		filter(set, kind, &mut got, dst_stride, &src, 0, src_stride, 16, h);
		assert_eq!(got, want, "{:?} {kind:?}, h {h}, src stride {src_stride}", set.set);
	}
}

// The SIMD kernels are x86_64's alone; elsewhere the target has nothing to compare.
#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
	/// Replays the inputs committed under `fuzz/regressions/kernels/`, and every kernel at every
	/// height with the tightest strides.
	#[test]
	fn regressions() {
		for op in 0..5 {
			for h in 0..16 {
				super::kernels(&[op, h, 0, 0, 0x5a, 1, 200, 3, 255, 0, 77, 128]);
			}
		}
		let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/kernels");
		// The published crate leaves out `fuzz/`. Skip only a missing directory, so an unreadable
		// one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			super::kernels(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
