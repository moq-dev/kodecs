//! What a framework callback hands back to the synchronous call that caused it.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};

use crate::{Error, api};

/// A callback's fixed state, and the one result it may leave between two takes.
///
/// The framework holds a raw pointer to it, so the session shares it by `Arc`. Moving a `Box` would
/// claim unique access again and invalidate that pointer.
pub(crate) struct Sink<S, T> {
	state: S,
	output: Mutex<Option<Result<T, Error>>>,
}

impl<S: Sync, T: Send> Sink<S, T> {
	pub fn new(state: S) -> Arc<Self> {
		Arc::new(Self {
			state,
			output: Mutex::new(None),
		})
	}

	/// The context pointer to register. It is valid for as long as any `Arc` of this sink.
	pub fn context(self: &Arc<Self>) -> *mut c_void {
		Arc::as_ptr(self).cast_mut().cast()
	}

	/// Remove the result, or fail if no callback has left one.
	pub fn take(&self) -> Result<T, Error> {
		let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
		output.take().unwrap_or(Err(Error::Output("missing callback")))
	}

	/// Leave the result of `read`, from any thread. A null context has nowhere to leave it, so the
	/// submission finds it missing. A panic becomes an error, as it must not unwind into the
	/// framework.
	///
	/// # Safety
	/// `context` is null or came from [`Self::context`] on a sink of this type that is still alive.
	#[expect(unsafe_code, reason = "a framework callback only gets a raw context pointer")]
	pub unsafe fn report(context: *mut c_void, read: impl FnOnce(&S) -> Result<T, Error>) {
		// SAFETY: the caller promises a live sink, which is only ever shared.
		let Some(sink) = (unsafe { context.cast::<Self>().as_ref() }) else {
			return;
		};
		let result = catch_unwind(AssertUnwindSafe(|| read(&sink.state))).map_err(|payload| {
			// Dropping the payload could panic again, so leak it.
			std::mem::forget(payload);
		});
		let mut output = sink.output.lock().unwrap_or_else(PoisonError::into_inner);
		*output = Some(match (api::report(output.is_some(), result.is_err()), result) {
			(api::Callback::Multiple, _) => Err(Error::Output("multiple callbacks")),
			(api::Callback::Panicked, _) | (_, Err(())) => Err(Error::Output("panicking callback")),
			(api::Callback::Accept, Ok(result)) => result,
		});
	}
}

#[cfg(test)]
mod test;
