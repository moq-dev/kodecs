//! Buffers dequeued from a [stream](crate::stream).

use super::stream::{Direction, Input, Output, Stream};

use crate::Error;
use crate::spa::buffer::{Chunk, Data, meta::MetaType};
use crate::spa::utils::Region;
use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;

mod lease;
pub use lease::{Lease, Plane};
pub(crate) use lease::{Pool, Ticket};
#[cfg(test)]
mod test;

thread_local! {
	// Buffers this thread has dequeued and neither queued back nor leased. Streams are !Send, so every
	// call that could unmap one of them runs on this thread and checks this first. Types can't
	// do it: callbacks are `'static`, so they can capture `Rc` handles, or any token that
	// mutators might require, and reach them while a buffer is borrowed.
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

/// Run a `process` callback, whose buffers cannot outlive it: any it forgot stop counting here,
/// since nothing borrows them any more.
pub(crate) fn scope(process: impl FnOnce()) {
	let outer = DEQUEUED.get();
	process();
	DEQUEUED.set(outer);
}

/// A capture buffer. PipeWire can map input read-only even when its plane flags say writable.
///
/// ```compile_fail,E0599
/// # use kodecs_pipewire::stream::InputProcess;
/// fn write(input: &InputProcess<'_>) {
///     input.dequeue_buffer().unwrap().data_mut(0);
/// }
/// ```
///
/// ```compile_fail,E0599
/// # use kodecs_pipewire::buffer::InputBuffer;
/// fn resize(buffer: &mut InputBuffer<'_>) { buffer.chunk_mut(0); }
/// ```
///
/// ```compile_fail,E0599
/// # use kodecs_pipewire::buffer::InputBuffer;
/// fn requested(buffer: &InputBuffer<'_>) { buffer.requested(); }
/// ```
pub type InputBuffer<'s> = Buffer<'s, Input>;

/// A playback buffer. Only capture buffers expose producer metadata.
///
/// ```compile_fail,E0599
/// # use kodecs_pipewire::stream::OutputProcess;
/// fn crop(output: &OutputProcess<'_>) { output.dequeue_buffer().unwrap().crop(); }
/// ```
pub type OutputBuffer<'s> = Buffer<'s, Output>;

/// A buffer dequeued in a [`process`](crate::stream::ListenerLocalBuilder::process) callback,
/// queued back to its stream when dropped.
///
/// Its planes, chunks, and mapped bytes stay valid for the whole borrow: it cannot leave the
/// callback, a stream dropped in the callback is destroyed after it, and while the buffer lives
/// this thread panics rather than disconnect or mutate a stream, or run a loop. [`lease`](Self::lease)
/// keeps its descriptors past the callback.
///
/// Forgetting it with [`std::mem::forget`] keeps it from its stream until PipeWire replaces the
/// stream's buffers, and leaves those calls panicking until the callback returns.
pub struct Buffer<'s, D: Direction> {
	buf: NonNull<crate::sys::pw_buffer>,

	// The stream owns this buffer and fixes its direction.
	stream: &'s Stream<D>,
}

impl<D: Direction> Buffer<'_, D> {
	/// # Safety
	/// `buf` must be NULL or dequeued from `stream` and not queued back, and the returned buffer
	/// must not outlive the callback it was dequeued in.
	pub(crate) unsafe fn from_raw(buf: *mut crate::sys::pw_buffer, stream: &Stream<D>) -> Option<Buffer<'_, D>> {
		let buf = NonNull::new(buf)?;
		DEQUEUED.set(DEQUEUED.get().saturating_add(1));
		Some(Buffer { buf, stream })
	}

	fn spa(&self) -> Option<&crate::spa::buffer::Buffer> {
		// SAFETY: the dequeued buffer stays mapped for this borrow and the wrapper is transparent.
		unsafe { self.buf.as_ref().buffer.cast::<crate::spa::buffer::Buffer>().as_ref() }
	}

	/// The buffer's planes.
	pub fn datas(&self) -> &[Data] {
		self.spa().map_or(&[], crate::spa::buffer::Buffer::datas)
	}

	/// Keep the buffer past the callback, without its mapped bytes, until the [`Lease`] drops.
	///
	/// On an output stream, dropping the lease submits the buffer with the chunks set before this.
	///
	/// # Errors
	/// Returns [`Error::NoMemory`] if the planes or lease table cannot be allocated.
	/// Returns [`Error::SpaError`] if a descriptor cannot be duplicated, the buffer is already
	/// leased (`EBUSY`), or the stream has exhausted its lease numbers (`EOVERFLOW`).
	/// Every error queues the buffer back at once.
	pub fn lease(self) -> Result<Lease, Error> {
		let lease = self.stream.pool().lease(self.buf, self.datas())?;
		// The lease queues it now.
		ManuallyDrop::new(self).release();
		Ok(lease)
	}

	/// Stop counting this buffer as borrowed.
	fn release(&mut self) {
		DEQUEUED.set(DEQUEUED.get().saturating_sub(1));
	}
}

impl InputBuffer<'_> {
	/// The payload of the first metadata record of this `kind`, which the stream asks for with
	/// a [`Meta`](crate::spa::param::ParamType::Meta) param. [`spa::meta`](crate::spa::meta) reads it.
	pub fn metadata(&self, kind: MetaType) -> Option<&[u8]> {
		self.spa()?.metadata(kind)
	}

	/// The visible region of a video frame, or `None` when the producer set none.
	///
	/// The producer chooses it, so check it against the negotiated size.
	pub fn crop(&self) -> Option<Region> {
		self.spa()?.crop()
	}
}

impl OutputBuffer<'_> {
	fn spa_mut(&mut self) -> Option<&mut crate::spa::buffer::Buffer> {
		let buffer = unsafe { self.buf.as_ref().buffer };
		// SAFETY: libpipewire's buffers stay mapped and dequeued, so exclusively ours, while
		// this borrows them, and keep chunks apart from mappings.
		(!buffer.is_null()).then(|| unsafe { crate::spa::buffer::Buffer::from_raw(buffer) })
	}

	/// Mutably borrow the mapped bytes of writable plane `index`.
	/// Returns `None` for a missing, unmapped or read-only plane.
	///
	/// Planes can share memory, such as NV12's two planes in one `MemFd`, so only one is
	/// borrowed at a time:
	///
	/// ```compile_fail,E0499
	/// # use kodecs_pipewire::buffer::OutputBuffer;
	/// fn split(buffer: &mut OutputBuffer<'_>) {
	///     let luma = buffer.data_mut(0);
	///     let chroma = buffer.data_mut(1);
	///     drop((luma, chroma));
	/// }
	/// ```
	///
	/// One after another is fine:
	///
	/// ```no_run
	/// # use kodecs_pipewire::buffer::OutputBuffer;
	/// fn clear(buffer: &mut OutputBuffer<'_>) {
	///     for plane in 0..buffer.datas().len() {
	///         if let Some(bytes) = buffer.data_mut(plane) {
	///             bytes.fill(0);
	///         }
	///     }
	/// }
	/// ```
	pub fn data_mut(&mut self, index: usize) -> Option<&mut [u8]> {
		self.spa_mut()?.data_mut(index)
	}

	/// Mutably borrow the chunk describing the valid bytes of plane `index`, if present.
	pub fn chunk_mut(&mut self, index: usize) -> Option<&mut Chunk> {
		self.spa_mut()?.chunk_mut(index)
	}

	/// Suggested playback amount for this cycle, in frames for audio. Zero means no suggestion.
	pub fn requested(&self) -> u64 {
		unsafe { self.buf.as_ref().requested }
	}
}

impl<D: Direction> Drop for Buffer<'_, D> {
	fn drop(&mut self) {
		unsafe {
			self.stream.queue_raw_buffer(self.buf.as_ptr());
		}
		self.release();
	}
}
