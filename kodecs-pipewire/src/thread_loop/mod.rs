// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::mem::MaybeUninit;

use crate::loop_::Loop;

mod box_;
pub use box_::*;
mod rc;
pub use rc::*;

/// A wrapper around the pipewire threaded loop interface. ThreadLoops are a higher level
/// of abstraction around the loop interface. A ThreadLoop can be used to spawn a new thread
/// that runs the wrapped loop.
#[repr(transparent)]
pub struct ThreadLoop(crate::sys::pw_thread_loop);

impl ThreadLoop {
	pub fn as_raw(&self) -> &crate::sys::pw_thread_loop {
		&self.0
	}

	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_thread_loop {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	pub fn loop_(&self) -> &Loop {
		unsafe {
			let pw_loop = crate::loaded().pw_thread_loop_get_loop(self.as_raw_ptr());
			// FIXME: Make sure pw_loop is not null
			&*(pw_loop.cast::<Loop>())
		}
	}

	/// Lock the Loop
	///
	/// This ensures that the loop thread will not access objects associated
	/// with the loop while the lock is held, `lock()` can be used multiple times
	/// from the same thread.
	///
	/// The lock needs to be held whenever you call any PipeWire function that
	/// uses an object associated with this loop. Make sure to not hold
	/// on to the lock more than necessary though, as the threaded loop stops
	/// while the lock is held.
	pub fn lock(&self) -> ThreadLoopLockGuard<'_> {
		ThreadLoopLockGuard::new(self)
	}

	/// Start the ThreadLoop
	pub fn start(&self) -> Result<(), crate::Error> {
		let res = unsafe { crate::loaded().pw_thread_loop_start(self.as_raw_ptr()) };
		crate::spa::utils::result::SpaResult::from_c(res).into_sync_result()?;
		Ok(())
	}

	/// Stop the ThreadLoop
	///
	/// Stopping the ThreadLoop must be called without the lock
	pub fn stop(&self) {
		unsafe {
			crate::loaded().pw_thread_loop_stop(self.as_raw_ptr());
		}
	}

	/// Signal all threads waiting with [`wait()`](`Self::wait`)
	pub fn signal(&self, signal: bool) {
		unsafe {
			crate::loaded().pw_thread_loop_signal(self.as_raw_ptr(), signal);
		}
	}

	/// Release the lock and wait
	///
	/// Release the lock and wait until some thread calls [`signal()`](`Self::signal`)
	pub fn wait(&self) {
		unsafe {
			crate::loaded().pw_thread_loop_wait(self.as_raw_ptr());
		}
	}

	/// Release the lock and wait a maximum of `timeout`
	/// until some thread calls [`signal()`](`Self::signal`).
	///
	/// Returns an `ETIMEDOUT` [`Error::SpaError`](crate::Error::SpaError) once `timeout` passes.
	pub fn timed_wait(&self, timeout: std::time::Duration) -> Result<(), crate::Error> {
		// `pw_thread_loop_timed_wait` takes whole seconds, so build the deadline in nanoseconds.
		let nanos = i64::try_from(timeout.as_nanos()).expect("Provided timeout does not fit in an i64 of nanoseconds");
		self.timed_wait_full(self.get_time(nanos)?)
	}

	/// Get a timespec suitable for [`timed_wait_full()`](`Self::timed_wait_full`)
	pub fn get_time(&self, timeout: i64) -> Result<libc::timespec, crate::Error> {
		let mut abstime = MaybeUninit::<libc::timespec>::uninit();
		let res = unsafe { crate::loaded().pw_thread_loop_get_time(self.as_raw_ptr(), abstime.as_mut_ptr(), timeout) };
		crate::spa::utils::result::SpaResult::from_c(res).into_sync_result()?;
		Ok(unsafe { abstime.assume_init() })
	}

	/// Release the lock and wait until `abstime` for some
	/// thread to call [`signal()`](`Self::signal`). Use [`get_time()`](`Self::get_time`)
	/// to get a suitable timespec.
	///
	/// Returns an `ETIMEDOUT` [`Error::SpaError`](crate::Error::SpaError) once `abstime` passes.
	pub fn timed_wait_full(&self, abstime: libc::timespec) -> Result<(), crate::Error> {
		let res = unsafe { crate::loaded().pw_thread_loop_timed_wait_full(self.as_raw_ptr(), &abstime) };
		crate::spa::utils::result::SpaResult::from_c(res).into_sync_result()?;
		Ok(())
	}

	/// Signal all threads executing [`signal()`](`Self::signal`) with `wait_for_accept`
	pub fn accept(&self) {
		unsafe {
			crate::loaded().pw_thread_loop_accept(self.as_raw_ptr());
		}
	}

	/// Whether the caller runs on the loop's thread.
	pub fn in_thread(&self) -> bool {
		unsafe { crate::loaded().pw_thread_loop_in_thread(self.as_raw_ptr()) }
	}
}

pub struct ThreadLoopLockGuard<'a> {
	thread_loop: &'a ThreadLoop,
}

impl<'a> ThreadLoopLockGuard<'a> {
	fn new(thread_loop: &'a ThreadLoop) -> Self {
		unsafe {
			crate::loaded().pw_thread_loop_lock(thread_loop.as_raw_ptr());
		}
		ThreadLoopLockGuard { thread_loop }
	}

	/// Unlock the loop
	///
	/// Equivalent to dropping the lock guard.
	pub fn unlock(self) {
		drop(self);
	}
}

impl<'a> Drop for ThreadLoopLockGuard<'a> {
	fn drop(&mut self) {
		unsafe {
			crate::loaded().pw_thread_loop_unlock(self.thread_loop.as_raw_ptr());
		}
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::ThreadLoopRc;
	use crate::spa::utils::result::Error;

	#[test]
	fn timed_wait_reports_timeout() {
		crate::loader::load_test();
		crate::init();
		let thread_loop = unsafe { ThreadLoopRc::new(None, None) }.unwrap();
		thread_loop.start().unwrap();
		let lock = thread_loop.lock();

		// Nothing signals, so the wait must time out rather than succeed.
		let res = thread_loop.timed_wait(Duration::from_millis(10));
		assert!(
			matches!(&res, Err(crate::Error::SpaError(e)) if *e == Error::new(libc::ETIMEDOUT)),
			"{res:?}"
		);

		// The loop thread signals once the wait releases the lock, well before the timeout.
		let event = thread_loop.loop_().add_event({
			let thread_loop = thread_loop.clone();
			move || thread_loop.signal(false)
		});
		event.signal().into_sync_result().unwrap();
		thread_loop.timed_wait(Duration::from_secs(10)).unwrap();

		drop(event);
		drop(lock);
		thread_loop.stop();
	}
}
