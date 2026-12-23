//! Heap and work accounting for the targets.
//!
//! This crate forbids unsafe code, so the binary that runs a target implements `GlobalAlloc` and
//! reports to [`allocated`] and [`freed`]; [`measure`] fails without one. The engine reports its
//! inner loops to [`work`](crate::work::work).

use std::cell::Cell;

/// What one run cost.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Usage {
	/// Heap bytes held now.
	live: usize,
	/// The most heap bytes held at once.
	pub(crate) peak: usize,
	/// Heap bytes allocated, freed or not.
	pub(crate) allocated: usize,
	/// Steps of the engine's inner loops.
	pub(crate) work: usize,
}

thread_local! {
	/// `const`, so the allocator reads it without allocating.
	static USAGE: Cell<Option<Usage>> = const { Cell::new(None) };
}

/// Change the usage of the run being measured on this thread, if any.
fn update(change: impl FnOnce(&mut Usage)) {
	// `try_with`, because TLS is unavailable while a thread is being torn down.
	let _ = USAGE.try_with(|cell| {
		if let Some(mut usage) = cell.get() {
			change(&mut usage);
			cell.set(Some(usage));
		}
	});
}

/// Count `bytes` this thread allocated. A replaying binary's global allocator calls it.
pub fn allocated(bytes: usize) {
	update(|usage| {
		usage.live += bytes;
		usage.peak = usage.peak.max(usage.live);
		usage.allocated += bytes;
	});
}

/// Count `bytes` this thread freed. A replaying binary's global allocator calls it.
pub fn freed(bytes: usize) {
	update(|usage| usage.live = usage.live.saturating_sub(bytes));
}

/// Count `steps` of an inner loop.
pub(crate) fn work(steps: usize) {
	update(|usage| usage.work += steps);
}

/// The steps counted so far in the run being measured.
pub(crate) fn worked() -> usize {
	USAGE.get().map_or(0, |usage| usage.work)
}

/// Run `run` and return what it cost.
pub(crate) fn measure<T>(run: impl FnOnce() -> T) -> (T, Usage) {
	USAGE.set(Some(Usage::default()));
	drop(std::hint::black_box(Box::new(0u8)));
	let counted = USAGE.take().is_some_and(|usage| usage.allocated > 0);
	assert!(
		counted,
		"the binary running this target registers no counting allocator"
	);

	USAGE.set(Some(Usage::default()));
	let result = run();
	(result, USAGE.take().expect("nothing else ends a measurement"))
}

/// The most a run may cost: a fixed amount, and so much for each byte of input.
pub(crate) struct Cap {
	pub(crate) peak: (usize, usize),
	pub(crate) allocated: (usize, usize),
	pub(crate) work: (usize, usize),
}

impl Cap {
	/// Fail if `usage` outgrew an input of `len` bytes.
	pub(crate) fn check(&self, len: usize, usage: Usage) {
		let limit = |(fixed, each): (usize, usize)| fixed + each * len;
		assert!(
			usage.peak <= limit(self.peak)
				&& usage.allocated <= limit(self.allocated)
				&& usage.work <= limit(self.work),
			"{len} bytes of input cost {usage:?}, past {} held, {} allocated or {} steps",
			limit(self.peak),
			limit(self.allocated),
			limit(self.work),
		);
	}
}
