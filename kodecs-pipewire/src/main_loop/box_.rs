// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{ops::Deref, ptr};

use crate::Error;

use super::MainLoop;

/// Smart pointer providing unique ownership of a PipeWire [main loop](super).
///
/// For shared ownership, see [`MainLoopRc`](super::MainLoopRc).
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Debug)]
pub struct MainLoopBox {
	ptr: std::ptr::NonNull<crate::sys::pw_main_loop>,
	// Destroys objects dropped inside callbacks at the start of each iteration.
	hook: ptr::NonNull<crate::spa::sys::spa_hook>,
}

impl MainLoopBox {
	/// Initialize Pipewire and create a new [`MainLoopBox`]
	pub fn new(properties: Option<&crate::spa::utils::dict::DictRef>) -> Result<Self, Error> {
		crate::init();

		unsafe {
			let props = properties.map_or(ptr::null(), |props| props.as_raw()).cast_mut();

			let raw = crate::loader::api()?.pw_main_loop_new(props);
			let ptr = ptr::NonNull::new(raw).ok_or(Error::CreationFailed)?;

			Ok(Self::from_raw(ptr))
		}
	}

	/// Create a new main loop from a raw [`pw_main_loop`](`crate::sys::pw_main_loop`), taking ownership of it.
	///
	/// # Safety
	/// The provided pointer must point to a valid, well aligned [`pw_main_loop`](`crate::sys::pw_main_loop`).
	///
	/// The raw loop should not be manually destroyed or moved, as the new [`MainLoopBox`] takes ownership of it.
	pub unsafe fn from_raw(ptr: ptr::NonNull<crate::sys::pw_main_loop>) -> Self {
		// SAFETY: the caller passes a live main loop, whose loop `Drop` and `into_raw` unhook.
		let hook = unsafe { crate::teardown::add_hook(crate::loaded().pw_main_loop_get_loop(ptr.as_ptr())) };
		Self { ptr, hook }
	}

	pub fn into_raw(self) -> std::ptr::NonNull<crate::sys::pw_main_loop> {
		// Use ManuallyDrop to give up ownership of the managed struct and not run the destructor.
		let this = std::mem::ManuallyDrop::new(self);
		// SAFETY: the hook `from_raw` added, on the still live loop.
		unsafe { crate::teardown::remove_hook(this.hook) };
		this.ptr
	}
}

impl std::ops::Deref for MainLoopBox {
	type Target = MainLoop;

	fn deref(&self) -> &Self::Target {
		unsafe { self.ptr.cast::<MainLoop>().as_ref() }
	}
}

impl AsRef<MainLoop> for MainLoopBox {
	fn as_ref(&self) -> &MainLoop {
		self.deref()
	}
}

impl std::ops::Drop for MainLoopBox {
	fn drop(&mut self) {
		let (ptr, hook) = (self.ptr, self.hook);
		// SAFETY: this box owned the main loop and its hook, and `destroy` runs outside every
		// callback, after anything queued that uses the loop.
		crate::teardown::destroy(move || unsafe {
			crate::teardown::remove_hook(hook);
			crate::loaded().pw_main_loop_destroy(ptr.as_ptr());
		});
	}
}
