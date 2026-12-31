// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{
	cell::{Cell, RefCell},
	ffi::CString,
	ops::Deref,
	ptr,
	rc::{Rc, Weak},
	time::{Duration, Instant},
};

use crate::spa::spa_interface_call_method;

use crate::{
	Error,
	loop_::{Loop, Timeout},
	proxy::{Proxy, ProxyT},
	registry::RegistryRc,
};

use super::{Core, CoreBox, PW_ID_CORE};

#[derive(Debug)]
struct CoreRcInner {
	core: CoreBox<'static>,
	// Store the context here, so that the context is not dropped before the core,
	// which may lead to undefined behaviour. Rusts drop order of struct fields
	// (from top to bottom) ensures that this is always destroyed _after_ the core.
	context: crate::context::ContextRc,
}

/// Reference counting smart pointer providing shared ownership of a PipeWire [core](super).
///
/// For the non-owning variant, see [`CoreWeak`].
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Debug, Clone)]
pub struct CoreRc {
	inner: Rc<CoreRcInner>,
}

impl CoreRc {
	/// Take ownership of a connected core.
	///
	/// # Safety
	/// `ptr` must be a live `pw_core` that `context` created and nothing else owns.
	pub(crate) unsafe fn from_raw(ptr: ptr::NonNull<crate::sys::pw_core>, context: crate::context::ContextRc) -> Self {
		let core = unsafe { CoreBox::from_raw(ptr) };

		Self {
			inner: Rc::new(CoreRcInner { core, context }),
		}
	}

	/// Create a new object on the PipeWire server from a factory.
	///
	/// You will need to specify what type you are expecting to be constructed by either using type inference or the
	/// turbofish syntax.
	///
	/// # Parameters
	/// - `factory_name` the name of the factory to use
	/// - `properties` extra properties that the new object will have
	///
	/// # Returns
	/// One of:
	/// - `Ok(P)` on success, where `P` is the newly created object
	/// - `Err(Error::InteriorNul)` if `factory_name` or `P`'s type name holds a NUL byte
	/// - `Err(Error::CreationFailed)` if the object could not be created
	/// - `Err(Error::WrongProxyType)` if the created type does not match the type `P` that the user is trying to create
	///
	/// `P` names the proxy type, such as [`Link`](crate::link::Link) for `link-factory`. The proxy holds
	/// this core, so it stays connected while the proxy lives. The request does not wait for a server reply.
	///
	/// # Panics
	/// Panics if a custom `P` supplies an unknown interface with no client version.
	pub fn create_object<P: ProxyT>(
		&self,
		factory_name: &str,
		properties: &impl AsRef<crate::spa::utils::dict::DictRef>,
	) -> Result<P, Error> {
		let factory_name = CString::new(factory_name)?;
		let type_ = P::type_();
		let type_str = CString::new(type_.to_string())?;

		let res = unsafe {
			spa_interface_call_method!(
				self.as_raw_ptr(),
				crate::sys::pw_core_methods,
				create_object,
				factory_name.as_ptr(),
				type_str.as_ptr(),
				type_.client_version(),
				properties.as_ref().as_raw_ptr(),
				0
			)
		};

		let ptr = ptr::NonNull::new(res.cast()).ok_or(Error::CreationFailed)?;

		// SAFETY: this core made the new proxy, which nothing else owns.
		unsafe { Proxy::new(ptr, self.clone()) }.downcast().map_err(|(_, e)| e)
	}

	/// Run the loop until the daemon has answered every request sent on this core before this one.
	///
	/// Other callbacks run meanwhile. A [`quit`](crate::main_loop::MainLoop::quit) one of them
	/// makes does not end the wait, but ends the next
	/// [`run`](crate::main_loop::MainLoop::run) or the one this was called inside.
	///
	/// # Errors
	/// - [`Error::Core`] if the daemon reports an error on the core first
	/// - [`Error::Timeout`] if it does not answer within `timeout`
	/// - [`Error::SpaError`] if the request cannot be sent or the loop cannot be polled
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`](crate::buffer::Buffer) or runs a
	/// [`remove_buffer`](crate::stream::ListenerLocalBuilder::remove_buffer) callback.
	pub fn roundtrip(&self, timeout: Duration) -> Result<(), Error> {
		crate::stream::assert_can_iterate();
		let start = Instant::now();
		let outcome = Rc::new(RefCell::new(None));
		let pending = Rc::new(Cell::new(None));
		let _listener = self
			.add_listener_local()
			.done({
				let (outcome, pending) = (outcome.clone(), pending.clone());
				move |id, seq| {
					if id == PW_ID_CORE && pending.get() == Some(seq) {
						outcome.borrow_mut().get_or_insert(Ok(()));
					}
				}
			})
			.error({
				let outcome = outcome.clone();
				move |id, _, res, message| {
					if id == PW_ID_CORE {
						outcome.borrow_mut().get_or_insert_with(|| {
							Err(Error::Core {
								res,
								message: message.to_owned(),
							})
						});
					}
				}
			})
			.register();
		// Listen first, so an error the request itself emits is not missed.
		pending.set(Some(self.sync(0)?));
		let mut expired = false;
		loop {
			// Checked before waiting too, since that error leaves nothing to wake the loop.
			if let Some(outcome) = outcome.take() {
				return outcome;
			}
			if expired {
				return Err(Error::Timeout);
			}
			let left = timeout.saturating_sub(start.elapsed());
			let wait = match left.is_zero() {
				true => Timeout::None,
				// The loop truncates to whole milliseconds, so a shorter wait would spin.
				false => Timeout::Finite(left.max(Duration::from_millis(1))),
			};
			expired = left.is_zero();
			self.loop_().iterate(wait)?;
		}
	}

	/// The loop this core runs on.
	pub(crate) fn loop_(&self) -> &Loop {
		self.inner.context.loop_()
	}

	/// Make a weak reference that does not keep the object alive.
	pub fn downgrade(&self) -> CoreWeak {
		let weak = Rc::downgrade(&self.inner);
		CoreWeak { weak }
	}

	/// Request the registry, retaining this core. Returns `CreationFailed` if no proxy is created.
	/// Register a listener before driving the loop to receive the initial globals.
	pub fn get_registry_rc(&self) -> Result<RegistryRc, Error> {
		unsafe {
			let registry = spa_interface_call_method!(
				self.as_raw_ptr(),
				crate::sys::pw_core_methods,
				get_registry,
				crate::sys::PW_VERSION_REGISTRY,
				0
			);
			let registry = ptr::NonNull::new(registry).ok_or(Error::CreationFailed)?;
			Ok(RegistryRc::from_raw(registry, self.clone()))
		}
	}
}

impl Deref for CoreRc {
	type Target = Core;

	fn deref(&self) -> &Self::Target {
		self.inner.core.deref()
	}
}

impl AsRef<Core> for CoreRc {
	fn as_ref(&self) -> &Core {
		self.deref()
	}
}

/// Non-owning reference to a [core](super) managed by [`CoreRc`].
///
/// The core can be accessed by calling [`upgrade`](Self::upgrade).
pub struct CoreWeak {
	weak: Weak<CoreRcInner>,
}

impl CoreWeak {
	/// Acquire a strong reference, or return `None` if the last owner has dropped.
	pub fn upgrade(&self) -> Option<CoreRc> {
		self.weak.upgrade().map(|inner| CoreRc { inner })
	}
}
