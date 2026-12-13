// Copyright 2025 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Wrappers around `VAProcPipeline` types.

use crate::bindings;
use std::ptr;

/// Wrapper over the `VAProcColorProperties` ffi type.
pub struct ProcColorProperties(bindings::VAProcColorProperties);

impl ProcColorProperties {
	/// Creates the bindgen field
	pub fn new(
		chroma_sample_location: u8,
		color_range: u8,
		colour_primaries: u8,
		transfer_characteristics: u8,
		matrix_coefficients: u8,
	) -> Self {
		Self(bindings::VAProcColorProperties {
			chroma_sample_location,
			color_range,
			colour_primaries,
			transfer_characteristics,
			matrix_coefficients,
			reserved: Default::default(),
		})
	}
}

impl Default for ProcColorProperties {
	fn default() -> Self {
		Self::new(0, 0, 0, 0, 0)
	}
}

/// Wrapper over the `VAProcPipelineParameterBuffer` FFI type.
///
/// Owns what the C struct's pointers point at, and points them there only in
/// [`inner_mut`](Self::inner_mut), so the pointers derive from the borrow libva is handed
/// rather than from one taken before the wrapper last moved.
pub struct ProcPipelineParameterBuffer {
	/// Every field but the pointers, which stay null until `inner_mut`.
	c_params: Box<bindings::VAProcPipelineParameterBuffer>,

	// Fields that own the data for the pointers in `c_params`.
	surface_region: Option<bindings::VARectangle>,
	output_region: Option<bindings::VARectangle>,
	filters: Option<Vec<bindings::VABufferID>>,
	forward_references: Option<Vec<bindings::VASurfaceID>>,
	backward_references: Option<Vec<bindings::VASurfaceID>>,
	additional_outputs: Option<Vec<bindings::VASurfaceID>>,
}

impl ProcPipelineParameterBuffer {
	/// Creates the wrapper.
	pub fn new(
		surface: bindings::VASurfaceID,
		surface_region: Option<bindings::VARectangle>,
		surface_color_standard: u8,
		output_region: Option<bindings::VARectangle>,
		output_background_color: u32,
		output_color_standard: u8,
		pipeline_flags: u32,
		filter_flags: u32,
		filters: Option<Vec<bindings::VABufferID>>,
		forward_references: Option<Vec<bindings::VASurfaceID>>,
		backward_references: Option<Vec<bindings::VASurfaceID>>,
		rotation_state: u32,
		mirror_state: u32,
		additional_outputs: Option<Vec<bindings::VASurfaceID>>,
		input_surface_flag: u32,
		output_surface_flag: u32,
		input_color_properties: ProcColorProperties,
		output_color_properties: ProcColorProperties,
		processing_mode: u32,
	) -> Self {
		Self {
			c_params: Box::new(bindings::VAProcPipelineParameterBuffer {
				surface,
				surface_region: ptr::null(),
				surface_color_standard: surface_color_standard as _,
				output_region: ptr::null(),
				output_background_color,
				output_color_standard: output_color_standard as _,
				pipeline_flags,
				filter_flags,
				filters: ptr::null_mut(),
				num_filters: 0,
				forward_references: ptr::null_mut(),
				num_forward_references: 0,
				backward_references: ptr::null_mut(),
				num_backward_references: 0,
				rotation_state,
				blend_state: ptr::null(),
				mirror_state,
				additional_outputs: ptr::null_mut(),
				num_additional_outputs: 0,
				input_surface_flag,
				output_surface_flag,
				input_color_properties: input_color_properties.0,
				output_color_properties: output_color_properties.0,
				processing_mode,
				output_hdr_metadata: ptr::null_mut(),
				va_reserved: Default::default(),
			}),
			surface_region,
			output_region,
			filters,
			forward_references,
			backward_references,
			additional_outputs,
		}
	}

	/// Returns the C struct with its pointers at the data `self` owns, valid while the borrow lasts.
	pub(crate) fn inner_mut(&mut self) -> &mut bindings::VAProcPipelineParameterBuffer {
		fn region(region: &Option<bindings::VARectangle>) -> *const bindings::VARectangle {
			region.as_ref().map_or(ptr::null(), ptr::from_ref)
		}
		// A list longer than `u32::MAX` goes out truncated: libva then reads less than is there.
		fn list<T>(list: &mut Option<Vec<T>>) -> (*mut T, u32) {
			list.as_mut().map_or((ptr::null_mut(), 0), |list| {
				(list.as_mut_ptr(), u32::try_from(list.len()).unwrap_or(u32::MAX))
			})
		}

		let params = &mut *self.c_params;
		params.surface_region = region(&self.surface_region);
		params.output_region = region(&self.output_region);
		(params.filters, params.num_filters) = list(&mut self.filters);
		(params.forward_references, params.num_forward_references) = list(&mut self.forward_references);
		(params.backward_references, params.num_backward_references) = list(&mut self.backward_references);
		(params.additional_outputs, params.num_additional_outputs) = list(&mut self.additional_outputs);
		params
	}
}

#[cfg(test)]
mod test;
