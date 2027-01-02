use super::*;

type Numbers = Sink<u32, u32>;

fn report(context: *mut c_void, token: *mut c_void, read: impl FnOnce(&u32, u64) -> u32) {
	// SAFETY: every caller passes null or the context of a live Numbers.
	#[expect(unsafe_code, reason = "stands in for the framework")]
	unsafe {
		Numbers::report(context, token, |state, time| Ok((Some(read(state, time)), false)));
	}
}

struct Context(*mut c_void, *mut c_void);

// SAFETY: the sink is Sync, and the opaque frame token is never dereferenced.
#[expect(unsafe_code, reason = "stands in for the framework")]
unsafe impl Send for Context {}

fn take(sink: &Numbers) -> Result<Option<u32>, Error> {
	sink.take(false)?.map(|out| out.frame).transpose().map(Option::flatten)
}

#[test]
fn context_survives_moving_its_owner() {
	let sink = Numbers::new(40, 2).unwrap();
	let context = Context(sink.context(), sink.reserve(2, None, false).unwrap().0);
	let session = Box::new(sink);
	std::thread::scope(|scope| {
		scope.spawn(move || {
			let context = context;
			report(context.0, context.1, |state, time| state + time as u32);
		});
		let (token, _) = session.reserve(3, None, false).unwrap();
		report(session.context(), token, |state, time| state + time as u32);
	});
	session.check_fenced().unwrap();
	assert_eq!(take(&session), Ok(Some(42)));
	assert_eq!(take(&session), Ok(Some(43)));
	assert_eq!(take(&session), Ok(None));
}

#[test]
fn contains_panics_and_repeats() {
	let sink = Numbers::new(1, 1).unwrap();
	let context = sink.context();
	struct Bomb;
	impl Drop for Bomb {
		fn drop(&mut self) {
			panic!("dropped the payload");
		}
	}
	let reserve = || sink.reserve(7, None, false).unwrap().0;
	report(context, reserve(), |_, _| std::panic::panic_any(Bomb));
	assert_eq!(take(&sink), Err(Error::Output("panicking callback")));
	let old = reserve();
	report(context, old, |state, _| *state);
	report(context, old, |state, _| *state);
	assert_eq!(take(&sink), Err(Error::Output("multiple callbacks")));

	let new = reserve();
	report(context, old, |_, _| panic!("read a stale callback"));
	assert_eq!(take(&sink), Err(Error::Output("unexpected callback")));
	report(context, new, |state, _| *state);
	assert_eq!(take(&sink), Ok(Some(1)));

	let token = reserve();
	report(std::ptr::null_mut(), token, |_, _| panic!("read without a sink"));
	assert_eq!(take(&sink), Ok(None));
	assert_eq!(sink.check_fenced(), Err(Error::Output("missing callback")));
	assert!(matches!(
		sink.take(true).unwrap().unwrap().frame,
		Err(Error::Output("missing callback"))
	));
}

#[test]
fn only_the_matching_miss_rearms_a_cut() {
	for honored in [true, false] {
		let sink = Numbers::new(0, 4).unwrap();
		let reserve = |cut| sink.reserve(7, None, cut).unwrap();
		let [(first, true), (second, false), (third, false), (fourth, false)] =
			[reserve(true), reserve(false), reserve(false), reserve(false)]
		else {
			panic!("an in-flight cut forced extra frames")
		};
		sink.complete(fourth, Some(4), false);
		sink.complete(third, Some(3), false);
		sink.complete(second, Some(2), false);
		assert_eq!(take(&sink), Ok(None));
		assert_eq!(sink.reserve(8, None, true), Err(Error::Full));
		sink.complete(first, Some(1), honored);
		assert_eq!(sink.reserve(8, None, true), Err(Error::Full));
		for n in 1..=4 {
			assert_eq!(take(&sink), Ok(Some(n)));
		}
		assert_eq!(reserve(false).1, !honored);
		assert!(!reserve(false).1);
	}
}

#[test]
fn a_new_cut_supersedes_an_in_flight_cut() {
	let sink = Numbers::new(0, 3).unwrap();
	let old = sink.reserve(100, None, true).unwrap();
	let next = sink.reserve(0, None, true).unwrap();
	assert!(old.1 && next.1);
	sink.complete(old.0, None, false);
	assert!(!sink.reserve(0, None, false).unwrap().1);
	assert!(sink.take(false).unwrap().unwrap().frame.unwrap().is_none());
	sink.complete(next.0, None, false);
	assert!(sink.reserve(0, None, false).unwrap().1);
}

#[test]
fn arbitrary_completion_order_matches_fifo_across_wraps() {
	for capacity in 1..=7 {
		let sink = Numbers::new(0, capacity).unwrap();
		let mut seed = 21u32;
		for round in 0..if cfg!(miri) { 3 } else { 1000 } {
			let mut input = Vec::new();
			for index in 0..capacity {
				let value = round * 7 + index as u32;
				let (token, force) = sink.reserve(u64::from(value % 3), None, false).unwrap();
				assert!(!force);
				input.push((token, value));
			}
			assert!(sink.full(0));
			while !input.is_empty() {
				seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
				let (token, value) = input.swap_remove(seed as usize % input.len());
				sink.complete(token, Some(value), false);
			}
			sink.check_fenced().unwrap();
			for index in 0..capacity {
				let value = round * 7 + index as u32;
				let result = sink.take(false).unwrap().unwrap();
				assert_eq!(
					(result.time, result.frame.unwrap()),
					(u64::from(value % 3), Some(value))
				);
			}
			assert!(sink.full(capacity));
			assert_eq!(take(&sink), Ok(None));
		}
	}
}

#[test]
fn fence_keeps_successful_packets_before_a_failed_callback() {
	let sink = Numbers::new(0, 4).unwrap();
	for i in 0..4 {
		let (token, _) = sink.reserve(i, None, false).unwrap();
		if i == 3 {
			sink.fail(token, Error::Dropped);
		} else {
			sink.complete(token, Some(i as u32), false);
		}
	}
	sink.check_fenced().unwrap();
	for expected in 0..3 {
		assert_eq!(take(&sink), Ok(Some(expected)));
	}
	assert_eq!(take(&sink), Err(Error::Dropped));
}
