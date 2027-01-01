use super::*;

type Numbers = Sink<u32, u32>;

fn report(context: *mut c_void, read: impl FnOnce(&u32) -> Result<u32, Error>) {
	// SAFETY: every caller below passes null or the context of a `Numbers` it still holds.
	#[expect(unsafe_code, reason = "stands in for the framework")]
	unsafe {
		Numbers::report(context, read);
	}
}

/// Hands the raw context to another thread, as a framework does.
struct Context(*mut c_void);

// SAFETY: the sink behind the pointer is `Sync`.
#[expect(unsafe_code, reason = "stands in for the framework")]
unsafe impl Send for Context {}

/// Miri rejects a context that moving the owner into its session invalidates.
#[test]
fn context_survives_moving_its_owner() {
	struct Session {
		sink: Arc<Numbers>,
	}
	let sink = Numbers::new(40);
	let context = Context(sink.context());
	let session = Box::new(Session { sink });
	std::thread::scope(|scope| {
		scope.spawn(move || {
			let context = context;
			report(context.0, |state| Ok(state + 2));
		});
	});
	assert_eq!(session.sink.take(), Ok(42));
	assert_eq!(session.sink.take(), Err(Error::Output("missing callback")));
}

#[test]
fn contains_panics_and_repeats() {
	let sink = Numbers::new(1);
	let context = sink.context();
	// Even a payload whose own drop panics stays contained.
	struct Bomb;
	impl Drop for Bomb {
		fn drop(&mut self) {
			panic!("dropped the payload");
		}
	}
	// It is leaked, which Miri would report if it had a size.
	report(context, |_| std::panic::panic_any(Bomb));
	assert_eq!(sink.take(), Err(Error::Output("panicking callback")));

	report(context, |state| Ok(*state));
	report(context, |state| Ok(*state));
	assert_eq!(sink.take(), Err(Error::Output("multiple callbacks")));
	report(context, |state| Ok(*state));
	assert_eq!(sink.take(), Ok(1));
}

#[test]
fn a_null_context_reads_nothing() {
	report(std::ptr::null_mut(), |_| panic!("read without a sink"));
}
