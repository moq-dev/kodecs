// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::error;

use crate::Config;
use crate::EncCodedBuffer;
use crate::Surface;
use crate::SurfaceMemoryDescriptor;
use crate::VaError;
use crate::bindings;
use crate::display::Display;
use crate::ffi_int;
use crate::va_check;

/// A VA context for a particular [`Display`].
pub struct Context {
	display: Display,
	id: bindings::VAContextID,
	/// Atomic so that an `Rc<Context>` stays `UnwindSafe`, which a `Cell` would take from its owners.
	destroyed: AtomicBool,
}

impl Context {
	/// Creates a Context by wrapping around a `vaCreateContext` call. This is just a helper for
	/// [`Display::create_context`].
	pub(crate) fn new<D: SurfaceMemoryDescriptor>(
		display: Display,
		config: &Config,
		coded_width: u32,
		coded_height: u32,
		surfaces: Option<&Vec<Surface<D>>>,
		progressive: bool,
	) -> Result<Rc<Self>, VaError> {
		let mut context_id = 0;
		let flags = if progressive {
			bindings::VA_PROGRESSIVE as i32
		} else {
			0
		};

		let mut render_targets = match surfaces {
			Some(surfaces) => Surface::as_id_vec(surfaces),
			None => Default::default(),
		};

		// Safe because `self` represents a valid VADisplay and render_targets
		// and ntargets are properly initialized. Note that render_targets==NULL
		// is valid so long as ntargets==0.
		va_check(unsafe {
			display.api().vaCreateContext(
				display.handle(),
				config.id(),
				ffi_int(coded_width)?,
				ffi_int(coded_height)?,
				flags,
				render_targets.as_mut_ptr(),
				ffi_int(render_targets.len())?,
				&mut context_id,
			)
		})?;

		Ok(Rc::new(Self {
			display,
			id: context_id,
			destroyed: AtomicBool::new(false),
		}))
	}

	/// Returns a shared reference to the [`Display`] used by this context.
	pub fn display(&self) -> &Display {
		&self.display
	}

	/// Returns the ID of this context.
	pub(crate) fn id(&self) -> bindings::VAContextID {
		self.id
	}

	/// Destroys the context before surfaces that belonged to a discarded picture
	/// are released. This is used to recover from a failed render or end call.
	pub(crate) fn destroy(&self) {
		if self.destroyed.swap(true, Ordering::AcqRel) {
			return;
		}
		// Safe because `self` represents a valid VAContext until this call.
		let status = va_check(unsafe { self.display.api().vaDestroyContext(self.display.handle(), self.id) });
		if let Err(e) = status {
			error!("vaDestroyContext failed: {e}");
		}
	}

	/// Request driver storage for coded output.
	pub fn create_enc_coded(self: &Rc<Self>, size: usize) -> Result<EncCodedBuffer, VaError> {
		EncCodedBuffer::new(Rc::clone(self), size)
	}
}

impl Drop for Context {
	fn drop(&mut self) {
		self.destroy();
	}
}
