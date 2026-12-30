//! kodecs-h265's inter prediction against FFmpeg's pictures, over the conformance streams that
//! `just fetch` keeps.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use kodecs_h264_harness::conformance::h265_bitstream;
use kodecs_h264_reference::h265_inter::{Compared, compare};

#[test]
fn conformance() {
	let streams: Vec<(&str, &str)> = include_str!("../../inputs/h265-conformance.txt")
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("input manifest lines have three fields");
			(next(), next())
		})
		.collect();
	let next = AtomicUsize::new(0);
	let results = Mutex::new((Compared::default(), Vec::new()));
	std::thread::scope(|scope| {
		for _ in 0..std::thread::available_parallelism().map_or(1, usize::from).min(16) {
			scope.spawn(|| {
				while let Some(&(name, sha256)) = streams.get(next.fetch_add(1, Ordering::Relaxed)) {
					let result = h265_bitstream(sha256)
						.map_err(|err| err.to_string())
						.and_then(|stream| compare(&stream));
					let mut results = results.lock().expect("no thread panics with the results");
					match result {
						// OPFLAG_C never outputs most of its pictures, so FFmpeg has no samples of them to compare.
						Ok(it) if it.compared * 3 > it.pictures => results.0 += it,
						Ok(it) => results.1.push(format!("{name}: compared too little: {it:?}")),
						Err(err) => results.1.push(format!("{name}: {err}")),
					}
				}
			});
		}
	});
	let (all, failures) = results.into_inner().expect("no thread panics with the results");
	assert!(failures.is_empty(), "{}", failures.join("\n"));
	println!("{all:?}");
	// The streams have some of all that inter prediction has.
	for (what, count) in [
		("merging", all.merged),
		("explicit vectors", all.explicit),
		("asymmetric partitions", all.asymmetric),
		("temporal vectors", all.temporal),
		("explicit weights", all.weighted),
		("two lists", all.bi),
		("long-term pictures", all.long_term),
		("skipped leading pictures", all.skipped),
		("open groups of pictures", all.open),
	] {
		assert!(count > 0, "nothing has {what}");
	}
}
