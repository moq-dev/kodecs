//! The `kernels` fuzz target's body: each SIMD and assembly kernel against its scalar twin, on
//! buffers exactly as long as the memory contract allows, flush against memory the caller makes
//! fault, so any read or write a byte outside the contract crashes.

use super::{Filter, Kernels, Set, filter};

/// Where the SIMD kernels' buffers live. The fuzz target backs it with guard pages, which catch
/// the assembly's accesses too, where AddressSanitizer sees only compiled code.
pub trait Memory {
	/// Copies `bytes` to where touching the byte just before them (`at_start`), or just after
	/// them, faults, and returns them there.
	fn place(&mut self, bytes: &[u8], at_start: bool) -> &mut [u8];
}

/// Exact-length vectors, for the x86_64 tests: a sanitizer, if any, flags accesses outside them.
#[cfg(all(test, target_arch = "x86_64"))]
pub struct Exact(Vec<u8>);

#[cfg(all(test, target_arch = "x86_64"))]
impl Memory for Exact {
	fn place(&mut self, bytes: &[u8], _at_start: bool) -> &mut [u8] {
		self.0 = bytes.to_vec();
		&mut self.0
	}
}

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

/// Runs one 16-wide filter, or the average, on fuzzed samples, geometry, and strides, and
/// checks that each SIMD set writes exactly what the scalar twin does, leaving the bytes between
/// rows alone, with every buffer flush against faulting memory at its start and then its end.
///
/// The first byte picks the filter or the average, the second the height, the next two pad each stride past
/// its minimum, the fifth fills `dst` beforehand, and the rest are the samples, repeated.
pub fn kernels<M: Memory>(data: &[u8], memory: &mut [M; 3]) {
	let sets = sets();
	let [op, h, src_pad, dst_pad, fill, samples @ ..] = data else {
		return;
	};
	let h = usize::from(h % 16) + 1;
	let dst_stride = 16 + usize::from(dst_pad % 32);
	// Zeros only when there are no samples to repeat.
	let mut samples = samples.iter().copied().cycle().chain(core::iter::repeat(0));
	let mut take = |len: usize| -> Vec<u8> { samples.by_ref().take(len).collect() };
	// The last row needs only its 16 bytes.
	let blank = vec![*fill; (h - 1) * dst_stride + 16];
	let scalar = Kernels::new(Set::Scalar).expect("the scalar kernels run everywhere");
	let [dst_memory, a_memory, b_memory] = memory;

	// Copying has no SIMD kernel. The assembly set's average is the intrinsic one.
	let kind = match op % 4 {
		0 => Filter::H,
		1 => Filter::V,
		2 => Filter::Hv,
		_ => {
			// `h` rows of 16, packed: the average's whole contract.
			let (a, b) = (take(16 * h), take(16 * h));
			let mut want = blank.clone();
			scalar.blend(&mut want, dst_stride, &a, &b, 16, h);
			for set in &sets {
				for at_start in [true, false] {
					let a = a_memory.place(&a, at_start);
					let b = b_memory.place(&b, at_start);
					let got = dst_memory.place(&blank, at_start);
					set.blend(got, dst_stride, a, b, 16, h);
					assert_eq!(got, &want[..], "{:?} average, h {h}", set.set);
				}
			}
			return;
		}
	};
	// The footprint is the whole of `src`: `h + 5` rows of 21, the last ending the slice.
	let src_stride = 21 + usize::from(src_pad % 32);
	let src = take((h + 4) * src_stride + 21);
	let mut want = blank.clone();
	filter(&scalar, kind, &mut want, dst_stride, &src, 0, src_stride, 16, h);
	for set in &sets {
		for at_start in [true, false] {
			let src = a_memory.place(&src, at_start);
			let got = dst_memory.place(&blank, at_start);
			filter(set, kind, got, dst_stride, src, 0, src_stride, 16, h);
			assert_eq!(got, &want[..], "{:?} {kind:?}, h {h}, src stride {src_stride}", set.set);
		}
	}
}

// The SIMD kernels are x86_64's alone; elsewhere the target has nothing to compare.
#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
	use super::super::{Kernels, Set};
	use super::Exact;

	fn run(data: &[u8]) {
		super::kernels(data, &mut [Exact(Vec::new()), Exact(Vec::new()), Exact(Vec::new())]);
	}

	/// Replays the inputs committed under `fuzz/regressions/kernels/`, and every kernel at every
	/// height with the tightest strides.
	#[test]
	fn regressions() {
		// Skip a CPU without AVX2; the fuzz target fails on one instead.
		if [Set::Intrinsics, Set::Asm]
			.into_iter()
			.all(|set| Kernels::new(set).is_none())
		{
			return;
		}
		for op in 0..4 {
			for h in 0..16 {
				// 17 samples, prime to the 21-byte stride, so rows and the two operands differ.
				run(&[
					op, h, 0, 0, 0x5a, 1, 200, 3, 255, 0, 77, 128, 9, 250, 31, 64, 17, 222, 5, 140, 99, 0,
				]);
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
			run(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
