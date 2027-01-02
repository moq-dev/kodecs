//! kodecs-h265's SSE2 path over the conformance streams, which `h265_decode.rs` decodes with AVX2 on CPUs that have it. The choice is
//! the whole process's, so this is a test binary of its own. Only a build with
//! `--cfg mir2rs_test_sets`, which `just reference` makes for it, can force SSE2.

#![cfg(mir2rs_test_sets)]

mod h265_streams;

use kodecs_h265::internals::{Vectors, each_vectors};

/// SSE2 decodes every Main stream to the samples that the ITU says, and so to those of AVX2.
#[test]
#[cfg_attr(not(target_arch = "x86_64"), ignore = "requires x86-64, where the SSE2 path exists")]
fn conformance() {
	let mut forced = false;
	each_vectors(|vectors| {
		if vectors == Vectors::Sse2 {
			h265_streams::conformance();
			forced = true;
		}
	});
	if !forced {
		println!("this CPU has no AVX2, so h265_decode.rs already ran SSE2");
	}
}
