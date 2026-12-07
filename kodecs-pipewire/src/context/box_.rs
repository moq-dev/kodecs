// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{marker::PhantomData, ops::Deref};

use crate::loop_::Loop;

use super::Context;

/// Smart pointer providing unique ownership of a PipeWire [context](super).
///
/// For shared ownership, see [`ContextRc`](super::ContextRc).
///
/// Dropped inside a callback, it destroys the context at the next loop iteration, when
/// `iterate` or `run` returns, or when another owner drops.
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Debug)]
pub(crate) struct ContextBox<'l> {
	ptr: std::ptr::NonNull<crate::sys::pw_context>,
	loop_: PhantomData<&'l Loop>,
}

impl<'l> ContextBox<'l> {
	/// Create a `ContextBox` by taking ownership of a raw `pw_context`.
	///
	/// # Safety
	/// The provided pointer must point to a valid, well aligned [`pw_context`](`crate::sys::pw_context`).
	///
	/// The raw context must not be manually destroyed or moved, as the new [`ContextBox`] takes
	/// ownership of it.
	///
	/// The lifetime of the returned box is unbounded. The caller is responsible to make sure
	/// that the loop used with this context outlives the context.
	pub(crate) unsafe fn from_raw(raw: std::ptr::NonNull<crate::sys::pw_context>) -> ContextBox<'l> {
		Self {
			ptr: raw,
			loop_: PhantomData,
		}
	}
}

impl<'l> std::ops::Deref for ContextBox<'l> {
	type Target = Context;

	fn deref(&self) -> &Self::Target {
		unsafe { self.ptr.cast::<Context>().as_ref() }
	}
}

impl<'l> AsRef<Context> for ContextBox<'l> {
	fn as_ref(&self) -> &Context {
		self.deref()
	}
}

impl<'l> std::ops::Drop for ContextBox<'l> {
	fn drop(&mut self) {
		let ptr = self.ptr;
		// SAFETY: this box owned the context, and `destroy` runs outside every callback.
		crate::teardown::destroy(move || unsafe {
			crate::loaded().pw_context_destroy(ptr.as_ptr());
		});
	}
}
