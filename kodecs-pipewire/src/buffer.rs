//! Buffers dequeued from a [stream](crate::stream).

use super::stream::Stream;

use crate::spa::buffer::Data;
use std::cell::Cell;
use std::convert::TryFrom;
use std::ptr::NonNull;

thread_local! {
	// Buffers this thread has dequeued and not yet queued back. Streams are !Send, so every
	// call that could unmap one of them runs on this thread and checks this first.
	static DEQUEUED: Cell<usize> = const { Cell::new(0) };
}

/// Panic if this thread borrows a dequeued [`Buffer`], which `action` could unmap or free.
pub(crate) fn assert_none_dequeued(action: &str) {
	let dequeued = DEQUEUED.get();
	assert!(
		dequeued == 0,
		"cannot {action} while {dequeued} dequeued PipeWire buffer(s) are borrowed"
	);
}

/// A buffer dequeued in a [`process`](crate::stream::ListenerLocalBuilder::process) callback,
/// queued back to its stream when dropped.
///
/// Its planes, chunks, and mapped bytes stay valid for the whole borrow: it cannot leave the
/// callback, and while it lives this thread panics rather than disconnect, mutate, or destroy a
/// stream, or run a loop.
pub struct Buffer<'s> {
	buf: NonNull<crate::sys::pw_buffer>,

	/// In Pipewire, buffers are owned by the stream that generated them.
	/// This reference ensures that this rule is respected.
	stream: &'s Stream,
}

impl Buffer<'_> {
	/// # Safety
	/// `buf` must be NULL or dequeued from `stream` and not queued back, and the returned buffer
	/// must not outlive the callback it was dequeued in.
	pub(crate) unsafe fn from_raw(buf: *mut crate::sys::pw_buffer, stream: &Stream) -> Option<Buffer<'_>> {
		let buf = NonNull::new(buf)?;
		DEQUEUED.set(DEQUEUED.get() + 1);
		Some(Buffer { buf, stream })
	}

	pub fn datas_mut(&mut self) -> &mut [Data] {
		let buffer: *mut crate::spa::sys::spa_buffer = unsafe { self.buf.as_ref().buffer };

		(if !buffer.is_null() && unsafe { (*buffer).n_datas > 0 && !(*buffer).datas.is_null() } {
			unsafe {
				let datas = (*buffer).datas as *mut Data;
				std::slice::from_raw_parts_mut(datas, usize::try_from((*buffer).n_datas).unwrap())
			}
		} else {
			&mut []
		}) as _
	}

	pub fn requested(&self) -> u64 {
		unsafe { self.buf.as_ref().requested }
	}
}

impl Drop for Buffer<'_> {
	fn drop(&mut self) {
		unsafe {
			self.stream.queue_raw_buffer(self.buf.as_ptr());
		}
		DEQUEUED.set(DEQUEUED.get() - 1);
	}
}
