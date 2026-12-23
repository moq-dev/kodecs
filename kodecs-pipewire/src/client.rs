// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Clients are the processes connected to the PipeWire server, one per connection.
//!
//! This module contains wrappers for [`pw_client`](https://docs.pipewire.org/group__pw__client.html)
//! and related items.

use bitflags::bitflags;
use libc::c_void;
use std::{ffi::CString, fmt, mem, ptr};

use crate::{
	Error,
	listener::{Registration, dispatch},
	permissions::Permission,
	proxy::{Listener, Proxy},
	spa::{
		spa_interface_call_method,
		utils::{
			dict::DictRef,
			result::{Error as SpaError, SpaResult},
		},
	},
	types::ObjectType,
};

/// A [proxy][Proxy] to a [client](self).
#[derive(Debug)]
pub struct Client {
	proxy: Proxy,
}

crate::proxy::impl_proxy_wrapper!(Client, ObjectType::Client);

/// The methods return once the request is sent. The server reports a refusal, such as a missing
/// permission, through [`ProxyListenerLocalBuilder::error`](crate::proxy::ProxyListenerLocalBuilder::error).
impl Client {
	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> ClientListenerLocalBuilder<'_> {
		ClientListenerLocalBuilder {
			client: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Send an error to the client, on each of its proxies for the global `id`.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) permissions on the client.
	///
	/// # Parameters
	/// `id`: The global id to report the error on \
	/// `res`: A negative errno \
	/// `message`: An error string
	///
	/// # Errors
	/// Returns [`Error::InteriorNul`] if `message` contains a NUL byte and [`Error::SpaError`] if
	/// the request cannot be sent.
	pub fn error(&self, id: u32, res: i32, message: &str) -> Result<(), Error> {
		let message = CString::new(message)?;
		// SAFETY: this holds a live client proxy, and `message` outlives the call.
		sent(unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_client_methods,
				error,
				id,
				res,
				message.as_ptr()
			)
		})
	}

	/// Update the client's properties.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) permissions on the client.
	///
	/// # Errors
	/// Returns [`Error::SpaError`] if the request cannot be sent.
	pub fn update_properties(&self, properties: &DictRef) -> Result<(), Error> {
		// SAFETY: this holds a live client proxy, and `properties` outlives the call.
		sent(unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_client_methods,
				update_properties,
				properties.as_raw_ptr()
			)
		})
	}

	/// Get the client's permissions.
	///
	/// A [`permissions`](ClientListenerLocalBuilder::permissions) event will be emitted.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) permissions on the client.
	///
	/// # Parameters
	/// `index`: The first index to query, `0` for first \
	/// `num`: The maximum number of items to get
	///
	/// # Errors
	/// Returns [`Error::SpaError`] if the request cannot be sent.
	pub fn get_permissions(&self, index: u32, num: u32) -> Result<(), Error> {
		// SAFETY: this holds a live client proxy.
		sent(unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_client_methods,
				get_permissions,
				index,
				num
			)
		})
	}

	/// Update the client's permissions on the global objects in the slice.
	///
	/// Globals can use the default permissions or can have specific permissions assigned to them.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) permissions on the client.
	///
	/// # Errors
	/// Returns [`Error::SpaError`] if the request cannot be sent, with `EINVAL` for over
	/// `u32::MAX` permissions.
	pub fn update_permissions(&self, permissions: &[Permission]) -> Result<(), Error> {
		let len = u32::try_from(permissions.len()).map_err(|_| SpaError::new(libc::EINVAL))?;
		// SAFETY: this holds a live client proxy, and `Permission` is `repr(transparent)` over
		// the C struct, `len` of which outlive the call.
		sent(unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_client_methods,
				update_permissions,
				len,
				permissions.as_ptr().cast()
			)
		})
	}
}

/// Whether a client method's request was sent.
fn sent(res: i32) -> Result<(), Error> {
	SpaResult::from_c(res).into_result()?;
	Ok(())
}

#[derive(Default)]
struct ListenerLocalCallbacks {
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	info: Option<Box<dyn Fn(&ClientInfoRef)>>,
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	permissions: Option<Box<dyn Fn(u32, &[Permission])>>,
}

/// A builder for registering client event callbacks.
///
/// Use [`Client::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`ClientListener`].
///
/// # Examples
/// ```
/// # use kodecs_pipewire::client::Client;
/// # fn example(client: Client) {
/// let client_listener = client.add_listener_local()
///     .info(|info| println!("New client info: {info:?}"))
///     .permissions(|index, permissions| {
///         println!("New client permissions: index {index}, permissions {permissions:?}");
///     })
///     .register();
/// # }
/// ```
pub struct ClientListenerLocalBuilder<'a> {
	client: &'a Client,
	cbs: ListenerLocalCallbacks,
}

/// Client information borrowed for the duration of an info callback.
#[repr(transparent)]
pub struct ClientInfoRef(crate::sys::pw_client_info);

impl ClientInfoRef {
	/// Global ID of this client.
	pub fn id(&self) -> u32 {
		self.0.id
	}

	/// Fields updated by this event.
	pub fn change_mask(&self) -> ClientChangeMask {
		ClientChangeMask::from_bits_retain(self.0.change_mask)
	}

	/// Client properties, if supplied in this event.
	pub fn props(&self) -> Option<&DictRef> {
		// SAFETY: a non-NULL `props` is a dictionary that lives as long as this info, and
		// `DictRef` is `repr(transparent)` over it.
		ptr::NonNull::new(self.0.props.cast::<DictRef>()).map(|ptr| unsafe { ptr.as_ref() })
	}
}

impl fmt::Debug for ClientInfoRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("ClientInfoRef")
			.field("id", &self.id())
			.field("change-mask", &self.change_mask())
			.field("props", &self.props())
			.finish()
	}
}

bitflags! {
	/// Fields updated in a client info event.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct ClientChangeMask: u64 {
		/// Client properties changed.
		const PROPS = crate::sys::PW_CLIENT_CHANGE_MASK_PROPS as u64;
	}
}

/// An owned listener for client events.
///
/// This is created by [`ClientListenerLocalBuilder`] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its proxy, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct ClientListener {
	_registration: Registration<crate::sys::pw_client_events, ListenerLocalCallbacks>,
}

impl Listener for ClientListener {}

impl<'a> ClientListenerLocalBuilder<'a> {
	/// Set the client `info` event callback of the listener.
	///
	/// # Callback parameters
	/// `info`: Info about the client
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::client::Client;
	/// # fn example(client: Client) {
	/// let client_listener = client.add_listener_local()
	///     .info(|info| println!("New client info: {info:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn info<F>(mut self, info: F) -> Self
	where
		F: Fn(&ClientInfoRef) + 'static,
	{
		self.cbs.info = Some(Box::new(info));
		self
	}

	/// Set the client `permissions` event callback of the listener.
	///
	/// This event is emitted as a result of [`get_permissions`](Client::get_permissions).
	///
	/// # Callback parameters
	/// `index`: Index of the first permission entry \
	/// `permissions`: The permissions
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::client::Client;
	/// # fn example(client: Client) {
	/// let client_listener = client.add_listener_local()
	///     .permissions(|index, permissions| {
	///         println!("New client permissions: index {index}, permissions {permissions:?}");
	///     })
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn permissions<F>(mut self, permissions: F) -> Self
	where
		F: Fn(u32, &[Permission]) + 'static,
	{
		self.cbs.permissions = Some(Box::new(permissions));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> ClientListener {
		unsafe extern "C" fn client_events_info(data: *mut c_void, info: *const crate::sys::pw_client_info) {
			// libpipewire never emits a NULL info, so skipping one costs nothing.
			let Some(info) = ptr::NonNull::new(info.cast_mut()) else {
				return;
			};
			// SAFETY: `info` is live for this event, `ClientInfoRef` is `repr(transparent)` over
			// it, and `data` is the pointer `Registration` passed.
			unsafe {
				let info = info.cast::<ClientInfoRef>().as_ref();
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.info {
						cb(info)
					}
				});
			}
		}

		unsafe extern "C" fn client_events_permissions(
			data: *mut c_void,
			index: u32,
			n_permissions: u32,
			permissions: *const crate::sys::pw_permission,
		) {
			let permissions = if permissions.is_null() {
				&[]
			} else {
				// SAFETY: the event carries `n_permissions` entries, live until it returns, and
				// `Permission` is `repr(transparent)` over them.
				unsafe { std::slice::from_raw_parts(permissions.cast::<Permission>(), n_permissions as usize) }
			};
			// SAFETY: `data` is the pointer `Registration` passed.
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.permissions {
						cb(index, permissions)
					}
				});
			}
		}

		// SAFETY: a zeroed table is an empty one, whose callbacks are all `None`.
		let mut e: crate::sys::pw_client_events = unsafe { mem::zeroed() };
		e.version = crate::sys::PW_VERSION_CLIENT_EVENTS;
		if self.cbs.info.is_some() {
			e.info = Some(client_events_info);
		}
		if self.cbs.permissions.is_some() {
			e.permissions = Some(client_events_permissions);
		}

		let proxy = self.client.proxy.as_ptr();
		// SAFETY: the proxy dispatches `e` with the callbacks' pointer on this thread.
		let registration = unsafe {
			Registration::new(e, self.cbs, ptr::NonNull::new(proxy), |hook, events, data| {
				spa_interface_call_method!(
					proxy,
					crate::sys::pw_client_methods,
					add_listener,
					hook.cast(),
					events,
					data
				);
			})
		};

		ClientListener {
			_registration: registration,
		}
	}
}
