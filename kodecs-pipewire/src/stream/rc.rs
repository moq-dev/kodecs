// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{
	ffi::CString,
	fmt,
	ops::Deref,
	ptr,
	rc::{Rc, Weak},
};

use crate::{
	Error,
	buffer::{Pool, Ticket},
	channel::AttachedReceiver,
	core::CoreRc,
	loop_::Loop,
	properties::PropertiesBox,
	stream::{Direction, Stream, StreamBox, StreamListener},
};

struct StreamRcInner<D: Direction> {
	stream: StreamBox<'static, D>,
	// Tells the pool which leased buffers libpipewire frees.
	_removed: StreamListener<D>,
	// Queues the buffers dropped leases give back. Its loop is the core's, so it drops first.
	_returned: AttachedReceiver<'static, Ticket>,
	// Store the core here, so that the core is not dropped before the stream,
	// which may lead to undefined behaviour. Rusts drop order of struct fields
	// (from top to bottom) ensures that this is always destroyed _after_ the context.
	_core: CoreRc,
}

impl<D: Direction> fmt::Debug for StreamRcInner<D> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("StreamRcInner").field("stream", &self.stream).finish()
	}
}

/// Reference counting smart pointer providing shared ownership of a PipeWire [stream](super).
///
/// For the non-owning variant, see [`StreamWeak`].
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Clone, Debug)]
pub struct StreamRc<D: Direction> {
	inner: Rc<StreamRcInner<D>>,
}

impl<D: Direction> StreamRc<D> {
	/// Create an unconnected stream that owns its properties and retains the core.
	///
	/// # Errors
	/// - [`Error::InteriorNul`] for a NUL byte in the name
	/// - [`Error::SpaError`] with the errno at `RLIMIT_NOFILE`, since each stream holds an eventfd
	/// - [`Error::CreationFailed`] if PipeWire cannot create it
	///
	/// # Aborts
	/// Aborts the process if PipeWire cannot register the eventfd with the loop.
	pub fn new(core: CoreRc, name: &str, properties: PropertiesBox) -> Result<Self, Error> {
		let name = CString::new(name)?;
		let (pool, returned) = Pool::new()?;
		// SAFETY: the core is live and kept below, and libpipewire takes the properties.
		let stream = unsafe {
			let raw = crate::loaded().pw_stream_new(core.as_raw_ptr(), name.as_ptr(), properties.into_raw());
			StreamBox::from_raw(ptr::NonNull::new(raw).ok_or(Error::CreationFailed)?, pool)
		};
		// libpipewire emits this for every buffer before freeing it, whatever the reason.
		let removed = stream
			.add_listener_local()
			.remove_raw_buffer(|stream, buffer| stream.pool().remove(buffer))
			.register();
		// SAFETY: `core` keeps the loop alive, and drops after everything that borrows this.
		let loop_ = unsafe { &*ptr::from_ref::<Loop>(core.loop_()) };
		Ok(Self {
			inner: Rc::new_cyclic(|weak| {
				let weak = StreamWeak { weak: weak.clone() };
				let returned = returned.attach(loop_, move |ticket| {
					// Holds the stream while queueing, which can call back into the application.
					if let Some(stream) = weak.upgrade()
						&& let Some(buffer) = stream.pool().reclaim(ticket)
					{
						// SAFETY: the lease dequeued it from this stream and gave it up, and the
						// stream has not removed it since.
						unsafe { stream.queue_raw_buffer(buffer.as_ptr()) };
					}
				});
				StreamRcInner {
					stream,
					_removed: removed,
					_returned: returned,
					_core: core,
				}
			}),
		})
	}

	/// Make a weak reference that does not keep the object alive.
	pub fn downgrade(&self) -> StreamWeak<D> {
		let weak = Rc::downgrade(&self.inner);
		StreamWeak { weak }
	}
}

impl<D: Direction> std::ops::Deref for StreamRc<D> {
	type Target = Stream<D>;

	fn deref(&self) -> &Self::Target {
		self.inner.stream.deref()
	}
}

impl<D: Direction> std::convert::AsRef<Stream<D>> for StreamRc<D> {
	fn as_ref(&self) -> &Stream<D> {
		self.deref()
	}
}

/// Non-owning reference to a [stream](super) managed by [`StreamRc`].
///
/// The stream can be accessed by calling [`upgrade`](Self::upgrade).
pub struct StreamWeak<D: Direction> {
	weak: Weak<StreamRcInner<D>>,
}

impl<D: Direction> StreamWeak<D> {
	/// Acquire a strong reference, or return `None` if the last owner has dropped.
	pub fn upgrade(&self) -> Option<StreamRc<D>> {
		self.weak.upgrade().map(|inner| StreamRc { inner })
	}
}
