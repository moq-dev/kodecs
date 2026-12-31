//! The ITU-T H.265.1 conformance streams that `just fetch` keeps.

use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use kodecs_h264_harness::conformance::{h265_bitstream, h265_md5s};
use kodecs_h264_reference::h265_decode::{access_units, md5};

/// Whether a stream is of the Main 10 profile, by its name.
pub fn is_main10(name: &str) -> bool {
	name.to_ascii_uppercase().contains("MAIN10")
}

/// Runs `check` with the bitstream and the hash of every stream that `select` takes, and says which fail.
pub fn check(
	select: impl Fn(&str) -> bool,
	count: usize,
	check: impl Fn(&str, &str, &[u8]) -> Result<(), String> + Sync,
) {
	let streams: Vec<(&str, &str)> = include_str!("../../../inputs/h265-conformance.txt")
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("input manifest lines have three fields");
			(next(), next())
		})
		.filter(|(name, _)| select(name))
		.collect();
	assert_eq!(streams.len(), count);
	let next = AtomicUsize::new(0);
	let failures = Mutex::new(Vec::new());
	std::thread::scope(|scope| {
		for _ in 0..std::thread::available_parallelism().map_or(1, usize::from).min(16) {
			scope.spawn(|| {
				while let Some(&(name, sha256)) = streams.get(next.fetch_add(1, Ordering::Relaxed)) {
					let result = h265_bitstream(sha256)
						.map_err(|err| err.to_string())
						.and_then(|stream| check(name, sha256, &stream));
					if let Err(err) = result {
						failures.lock().expect("no thread panics with it").push((name, err));
					}
				}
			});
		}
	});
	let mut failures = failures.into_inner().expect("no thread panics with it");
	failures.sort();
	let mut text = String::new();
	for (name, err) in &failures {
		writeln!(text, "{name}: {err}").expect("a string takes everything");
	}
	assert!(failures.is_empty(), "{} of {count} streams:\n{text}", failures.len());
}

/// Checks that every Main stream decodes to exactly the samples that the ITU says.
pub fn conformance() {
	check(
		|name| !is_main10(name),
		136,
		|_, sha256, stream| {
			let units = access_units(stream).map_err(|err| err.to_string())?;
			let ours = md5(&units).map_err(|err| err.to_string())?;
			let hex = ours.iter().fold(String::new(), |mut hex, byte| {
				write!(hex, "{byte:02x}").expect("a string takes everything");
				hex
			});
			let theirs = h265_md5s(sha256).map_err(|err| err.to_string())?;
			if !theirs.contains(&hex) {
				return Err(format!("decodes to {hex}, but its archive has {theirs:?}"));
			}
			Ok(())
		},
	);
}
