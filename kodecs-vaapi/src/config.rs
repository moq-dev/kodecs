// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use tracing::error;

use crate::VaError;
use crate::bindings;
use crate::display::Display;
use crate::ffi_int;
use crate::va_check;

/// A configuration for a given [`Display`].
pub struct Config {
	display: Display,
	id: bindings::VAConfigID,
}

impl Config {
	/// Creates a Config by wrapping around the `vaCreateConfig` call. This is just a helper for
	/// [`Display::create_config`].
	pub(crate) fn new(
		display: Display,
		mut attrs: Vec<bindings::VAConfigAttrib>,
		profile: bindings::VAProfile::Type,
		entrypoint: bindings::VAEntrypoint::Type,
	) -> Result<Self, VaError> {
		let mut config_id = 0u32;

		// Safe because `self` represents a valid `VADisplay`.
		//
		// The `attrs` vector is also properly initialized and its actual size is passed to
		// `vaCreateConfig`, so it is impossible to write past the end of its storage by mistake.
		va_check(unsafe {
			display.api().vaCreateConfig(
				display.handle(),
				profile,
				entrypoint,
				attrs.as_mut_ptr(),
				ffi_int(attrs.len())?,
				&mut config_id,
			)
		})?;

		Ok(Self { display, id: config_id })
	}

	/// Returns the ID of this config.
	pub(crate) fn id(&self) -> bindings::VAConfigID {
		self.id
	}

	// Queries surface attributes for this config.
	//
	// This function queries for all supported attributes for this configuration. In particular, if
	// the underlying hardware supports the creation of VA surfaces in various formats, then this
	// function will enumerate all pixel formats that are supported.
	pub(crate) fn query_surface_attributes(&self) -> Result<Vec<bindings::VASurfaceAttrib>, VaError> {
		// Safe because `self` represents a valid VAConfig. We first query how
		// much space is needed by the C API by passing in NULL in the first
		// call to `vaQuerySurfaceAttributes`.
		let mut attrs_len: std::os::raw::c_uint = 0;
		va_check(unsafe {
			self.display.api().vaQuerySurfaceAttributes(
				self.display.handle(),
				self.id,
				std::ptr::null_mut(),
				&mut attrs_len,
			)
		})?;

		let capacity = attrs_len as usize;
		let mut attrs = Vec::with_capacity(capacity);
		let mut len: std::os::raw::c_uint = attrs_len;
		// Safe because we allocate a vector with the required capacity as
		// returned by the initial call to vaQuerySurfaceAttributes. We then
		// pass a valid pointer to it.
		va_check(unsafe {
			self.display
				.api()
				.vaQuerySurfaceAttributes(self.display.handle(), self.id, attrs.as_mut_ptr(), &mut len)
		})?;
		if len as usize > capacity {
			return Err(VaError::status(bindings::VA_STATUS_ERROR_OPERATION_FAILED));
		}

		// Safe because vaQuerySurfaceAttributes wrote `len` entries, which fit the capacity.
		unsafe {
			attrs.set_len(len as usize);
		}

		Ok(attrs)
	}
}

impl Drop for Config {
	fn drop(&mut self) {
		// Safe because `self` represents a valid Config.
		let status = va_check(unsafe { self.display.api().vaDestroyConfig(self.display.handle(), self.id) });

		if let Err(e) = status {
			error!("vaDestroyConfig failed: {e}");
		}
	}
}
