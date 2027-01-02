// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use std::borrow::Borrow;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::SurfaceMemoryDescriptor;
use crate::VaError;
use crate::bindings;
use crate::buffer::{Buffers, VaParam};
use crate::context::Context;
use crate::ffi_int;
use crate::surface::Surface;
use crate::va_check;

// Use the sealed trait pattern to make sure that new states are not created in caller code. More
// information about the sealed trait pattern can be found at
// <https://rust-lang.github.io/api-guidelines/future-proofing.html#sealed-traits-protect-against-downstream-implementations-c-sealed>
mod private {
	pub trait Sealed {}
}

/// A `Picture` will only have valid YUV data after a sequence of operations are performed in a
/// particular order. This order correspond to the following VA-API calls: `vaBeginPicture`,
/// `vaRenderPicture`, `vaEndPicture` and `vaSyncSurface`. This trait enforces this ordering by
/// implementing the Typestate pattern to constrain what operations are available in what particular
/// states.
///
/// The states for the state machine are:
///
/// * PictureNew -> PictureBegin
/// * PictureBegin -> PictureRender
/// * PictureRender ->PictureEnd
///
/// More information about the Typestate pattern can be found at
/// <http://cliffle.com/blog/rust-typestate/>
pub trait PictureState: private::Sealed {}

/// Represents a `Picture` that has just been created.
pub enum PictureNew {}
impl PictureState for PictureNew {}
impl private::Sealed for PictureNew {}

/// Represents a `Picture` after `vaBeginPicture` has been called.
pub enum PictureBegin {}
impl PictureState for PictureBegin {}
impl private::Sealed for PictureBegin {}

/// Represents a `Picture` after `vaRenderPicture` has been called.
pub enum PictureRender {}
impl PictureState for PictureRender {}
impl private::Sealed for PictureRender {}

/// Represents a `Picture` after `vaEndPicture` has been called.
pub enum PictureEnd {}
impl PictureState for PictureEnd {}
impl private::Sealed for PictureEnd {}

/// Inner type for [`Picture`], that is, the part that exists in all states.
struct PictureInner<T> {
	buffers: Buffers,
	/// Contains the actual decoded data.
	surface: T,
}

/// A `Surface` that is being rendered into.
///
/// This struct abstracts the decoding flow using `vaBeginPicture`, `vaRenderPicture`,
/// `vaEndPicture` and `vaSyncSurface` in a type-safe way.
///
/// The surface will have valid picture data after all the stages of decoding are called.
///
/// The `T` generic parameter must be `Borrow<Surface<_>>`, i.e. it can be [`Surface`] directly or
/// some other type that contains one.
///
/// No constraint on `T` is specified in this declaration because specifying it here would force us
/// to add the generic argument of [`Surface`] to this type as well, turning it into a type with 3
/// generics, one of which is redundant. To avoid that we leave `T` unconstrained and instead
/// constrain the methods that require to act on it as a [`Surface`].
pub struct Picture<S: PictureState, T> {
	inner: PictureInner<T>,
	phantom: std::marker::PhantomData<S>,
}

impl<T> Picture<PictureNew, T> {
	/// Creates a new Picture. `surface` is the underlying surface that libva will render to.
	pub fn new<D: SurfaceMemoryDescriptor>(context: Rc<Context>, surface: T) -> Self
	where
		T: Borrow<Surface<D>>,
	{
		Self {
			inner: PictureInner {
				buffers: Buffers::new(context),
				surface,
			},

			phantom: PhantomData,
		}
	}

	/// Allocate the whole encode submission before creating any VA buffer.
	pub(crate) fn reserve(&mut self, count: usize) -> Result<(), std::collections::TryReserveError> {
		self.inner.buffers.reserve(count)
	}

	/// Creates and adds one stack-borrowed parameter buffer.
	pub(crate) fn add_param<U: VaParam>(&mut self, data: &U) -> Result<(), VaError> {
		self.inner.buffers.param(data)
	}

	/// Creates and adds one borrowed byte buffer.
	pub(crate) fn add_bytes(&mut self, kind: bindings::VABufferType::Type, data: &[u8]) -> Result<(), VaError> {
		self.inner.buffers.bytes(kind, data)
	}

	/// Wrapper around `vaBeginPicture`.
	pub fn begin<D: SurfaceMemoryDescriptor>(mut self) -> Result<Picture<PictureBegin, T>, VaError>
	where
		T: Borrow<Surface<D>>,
	{
		ffi_int::<i32, _>(self.inner.buffers.ids().len())?;
		// Safe because `self.inner.buffers.context` represents a valid VAContext and
		// `self.inner.surface` represents a valid VASurface.
		let res = va_check(unsafe {
			self.inner.buffers.context.display().api().vaBeginPicture(
				self.inner.buffers.context.display().handle(),
				self.inner.buffers.context.id(),
				self.surface().id(),
			)
		});

		res.map(|()| Picture {
			inner: self.inner,
			phantom: PhantomData,
		})
	}
}

impl<T> Picture<PictureBegin, T> {
	/// Wrapper around `vaRenderPicture`.
	pub fn render(mut self) -> Result<Picture<PictureRender, T>, VaError> {
		let ids = self.inner.buffers.ids();
		let (ptr, len) = (ids.as_mut_ptr(), ids.len() as i32);
		let context = &self.inner.buffers.context;
		// Safe because the buffer group owns the context and each id.
		// Begin checked the count, and libva only reads these ids here.
		va_check(unsafe {
			context
				.display()
				.api()
				.vaRenderPicture(context.display().handle(), context.id(), ptr, len)
		})
		.map(|()| Picture {
			inner: self.inner,
			phantom: PhantomData,
		})
	}
}

impl<T> Picture<PictureRender, T> {
	/// Wrapper around `vaEndPicture`.
	pub fn end(self) -> Result<Picture<PictureEnd, T>, VaError> {
		// Safe because `self.inner.buffers.context` represents a valid `VAContext`.
		va_check(unsafe {
			self.inner.buffers.context.display().api().vaEndPicture(
				self.inner.buffers.context.display().handle(),
				self.inner.buffers.context.id(),
			)
		})
		.map(|()| Picture {
			inner: self.inner,
			phantom: PhantomData,
		})
	}
}

impl<S: PictureState, T> Picture<S, T> {
	/// Returns a reference to the underlying `Surface`.
	///
	/// If you are interested in obtaining the container of the `Surface`, use `as_ref()` instead.
	/// This is a convenience method to avoid having to call `borrow()` every time the surface is
	/// needed.
	pub fn surface<D: SurfaceMemoryDescriptor>(&self) -> &Surface<D>
	where
		T: Borrow<Surface<D>>,
	{
		self.as_ref().borrow()
	}
}

impl<S: PictureState, T> AsRef<T> for Picture<S, T> {
	fn as_ref(&self) -> &T {
		&self.inner.surface
	}
}
