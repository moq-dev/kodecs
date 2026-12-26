// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Wrapper that runs a [loop](crate::loop_) in the current thread.
//!
//! This module contains wrappers for [`pw_main_loop`](https://docs.pipewire.org/group__pw__main__loop.html) and related items.

use std::{cell::Cell, ptr};

use crate::{
	Error,
	loop_::{Loop, Timeout},
};

mod rc;
pub use rc::*;
#[cfg(test)]
mod test;

/// A [main loop](self), owned by the thread that created it until it drops.
///
/// libpipewire runs every callback of a loop on the thread that owns it, so none run on another
/// thread even while this one is not running the loop.
///
/// [`MainLoopRc`] creates and shares one.
#[derive(Debug)]
pub struct MainLoop {
	ptr: ptr::NonNull<crate::sys::pw_main_loop>,
	// Destroys objects dropped inside callbacks at the start of each iteration.
	hook: ptr::NonNull<crate::spa::sys::spa_hook>,
	// Set by `quit` until a `run` consumes it.
	quit: Cell<bool>,
}

impl MainLoop {
	fn new(properties: Option<&crate::spa::utils::dict::DictRef>) -> Result<Self, Error> {
		let props = properties.map_or(ptr::null(), |props| props.as_raw_ptr().cast_const());
		let api = crate::loader::api()?;
		// SAFETY: `props` is NULL or a live dictionary, which the call copies.
		let ptr = ptr::NonNull::new(unsafe { api.pw_main_loop_new(props) }).ok_or(Error::CreationFailed)?;
		// SAFETY: the main loop is live.
		let loop_ = unsafe { api.pw_main_loop_get_loop(ptr.as_ptr()) };
		if loop_.is_null() {
			// Leaked: destroying a main loop without a loop dereferences NULL.
			return Err(Error::CreationFailed);
		}
		// SAFETY: the loop is live and unowned by other threads, and `Drop` unhooks and leaves it
		// on this thread, since a `MainLoop` is `!Send`.
		let hook = unsafe {
			(*loop_.cast::<Loop>()).enter();
			crate::teardown::add_hook(loop_)
		};
		Ok(Self {
			ptr,
			hook,
			quit: Cell::new(false),
		})
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub(crate) fn as_raw_ptr(&self) -> *mut crate::sys::pw_main_loop {
		self.ptr.as_ptr()
	}

	/// Borrow the event loop to register sources or drive a single iteration.
	pub fn loop_(&self) -> &Loop {
		// SAFETY: construction checked the loop is non-null, and it lives as long as its main loop.
		unsafe { &*crate::loaded().pw_main_loop_get_loop(self.as_raw_ptr()).cast::<Loop>() }
	}

	/// Run the loop until [`quit`](Self::quit), at once if it was called since the last run.
	///
	/// # Panics
	/// If the loop cannot be polled, or while this thread borrows a dequeued
	/// [`Buffer`](crate::buffer::Buffer) or runs a
	/// [`remove_buffer`](crate::stream::ListenerLocalBuilder::remove_buffer) callback.
	pub fn run(&self) {
		// Not `pw_main_loop_run`, which forgets an earlier quit and enters the loop again.
		while !self.quit.take() {
			#[expect(clippy::expect_used, reason = "only closing the loop's own fd gets here")]
			self.loop_().iterate(Timeout::Infinite).expect("cannot poll the loop");
		}
		// An earlier quit skips every iteration, which would have done this.
		crate::teardown::drain();
	}

	/// End one [`run`](Self::run): the innermost in progress, once its current iteration ends, or
	/// else the next. Calls before a run ends count as one.
	pub fn quit(&self) {
		self.quit.set(true);
	}
}

impl Drop for MainLoop {
	fn drop(&mut self) {
		let (ptr, hook) = (self.ptr, self.hook);
		// SAFETY: this owned the main loop, its hook, and one `enter` on this thread, and
		// `destroy` runs outside every callback, after anything queued that uses the loop.
		crate::teardown::destroy(move || unsafe {
			let api = crate::loaded();
			crate::teardown::remove_hook(hook);
			(*api.pw_main_loop_get_loop(ptr.as_ptr()).cast::<Loop>()).leave();
			api.pw_main_loop_destroy(ptr.as_ptr());
		});
	}
}

impl std::convert::AsRef<Loop> for MainLoop {
	fn as_ref(&self) -> &Loop {
		self.loop_()
	}
}
