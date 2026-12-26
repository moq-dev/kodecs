// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use crate::{buffer::Pool, core::Core};
use std::{cell::Cell, marker::PhantomData, ptr, rc::Rc};

use super::{Direction, Node, Stream};

/// Smart pointer providing unique ownership of a PipeWire [stream](super).
///
/// For shared ownership, see [`StreamRc`](super::StreamRc).
///
/// Dropped inside a callback, it destroys the stream at the next loop iteration, when
/// `iterate` or `run` returns, or when another owner drops, since libpipewire keeps using a
/// stream after emitting its events.
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
pub(crate) struct StreamBox<'c, D: Direction> {
	// At a stable address, which its listeners' callbacks point to until it is destroyed.
	stream: Rc<Stream<D>>,
	core: PhantomData<&'c Core>,
}

impl<'c, D: Direction> StreamBox<'c, D> {
	/// Create a [`StreamBox`] by taking ownership of a raw [`pw_stream`](`crate::sys::pw_stream`).
	///
	/// # Safety
	/// The provided pointer must point to a valid, well aligned [`pw_stream`](`crate::sys::pw_stream`).
	///
	/// The raw stream must not be manually destroyed or moved, as the new [`StreamBox`] takes
	/// ownership of it.
	///
	/// The lifetime of the returned box is unbounded. The caller is responsible to make sure
	/// that the `core` used with this stream outlives the stream.
	pub(crate) unsafe fn from_raw(raw: ptr::NonNull<crate::sys::pw_stream>, pool: Pool) -> StreamBox<'c, D> {
		Self {
			stream: Rc::new(Stream {
				direction: PhantomData,
				ptr: raw,
				node: Cell::new(None),
				calling: Cell::new(0),
				pool,
			}),
			core: PhantomData,
		}
	}
}

impl<'c, D: Direction> std::ops::Deref for StreamBox<'c, D> {
	type Target = Stream<D>;

	fn deref(&self) -> &Self::Target {
		&self.stream
	}
}

impl<'c, D: Direction> std::fmt::Debug for StreamBox<'c, D> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("StreamBox")
			.field("name", &self.name())
			.field("state", &self.state())
			.field("node-id", &self.node_id())
			.field("properties", &self.properties())
			.finish()
	}
}

impl<'c, D: Direction> std::ops::Drop for StreamBox<'c, D> {
	fn drop(&mut self) {
		// A dequeued buffer exists only inside a `process` callback, so this destroy waits for it.
		let stream = self.stream.clone();
		crate::teardown::destroy(move || {
			// Destroying disconnects and emits events, whose callbacks must not reconnect.
			stream.node.set(Some(Node::Destroying));
			// SAFETY: this box owned the stream, and no callback is running.
			unsafe { crate::loaded().pw_stream_destroy(stream.as_raw_ptr()) }
		});
	}
}
