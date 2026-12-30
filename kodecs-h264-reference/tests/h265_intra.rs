//! kodecs-h265's coding tree units against FFmpeg's samples, over the conformance streams that
//! `just fetch` keeps.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use kodecs_h264_harness::conformance::h265_bitstream;
use kodecs_h264_reference::h265_intra::{Compared, compare};

/// The name and the hash of each stream.
fn streams() -> Vec<(&'static str, &'static str)> {
	include_str!("../../inputs/h265-conformance.txt")
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("input manifest lines have three fields");
			(next(), next())
		})
		.collect()
}

#[test]
fn conformance() {
	let streams = streams();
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
						// FFmpeg leaves out pictures the stream says not to output, but never most.
						Ok(it) if it.compared * 2 > it.pictures => results.0 += it,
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
	// The streams have some of all that the comparison covers.
	for (what, count) in [
		("a whole picture", all.whole),
		("transform skip in a whole picture", all.whole_skipped),
		("PCM in a whole picture", all.whole_pcm),
		("scaling lists in a whole picture", all.whole_scaled),
		("residual", all.residuals),
		("transform skip", all.skipped),
		("bypass", all.bypassed),
		("PCM", all.pcm),
		("scaling lists", all.scaled),
	] {
		assert!(count > 0, "no block has {what}");
	}
}
