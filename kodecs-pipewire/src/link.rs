// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Links connect two ports of opposite direction, making media flow from the output port to the input port.
//!
//! A link negotiates a format and buffers between ports. A port can be linked to many other ports, and PipeWire mixes
//! and duplicates the buffers.
//!
//! Create one with [`CoreRc::create_object`](crate::core::CoreRc::create_object) and the `link-factory` factory.
//! Unless its `object.linger` property is set, the link lives as long as its [`Link`].
//!
//! This module contains wrappers for [`pw_link`](https://docs.pipewire.org/group__pw__link.html)
//! and related items.

use bitflags::bitflags;
use libc::c_void;
use std::{borrow::Cow, fmt, mem, ptr};

use crate::{
	listener::{Registration, dispatch},
	proxy::{Listener, Proxy},
	spa::{pod::Pod, spa_interface_call_method, utils::dict::DictRef},
	types::ObjectType,
};

/// A [proxy][Proxy] to a [link](self).
#[derive(Debug)]
pub struct Link {
	proxy: Proxy,
}

crate::proxy::impl_proxy_wrapper!(Link, ObjectType::Link);

impl Link {
	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> LinkListenerLocalBuilder<'_> {
		LinkListenerLocalBuilder {
			link: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}
}

#[derive(Default)]
struct ListenerLocalCallbacks {
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	info: Option<Box<dyn Fn(&LinkInfoRef)>>,
}

/// A builder for registering link event callbacks.
///
/// Use [`Link::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`LinkListener`].
///
/// # Examples
/// ```
/// # use kodecs_pipewire::link::Link;
/// # fn example(link: Link) {
/// let link_listener = link.add_listener_local()
///     .info(|info| println!("New link info: {info:?}"))
///     .register();
/// # }
/// ```
pub struct LinkListenerLocalBuilder<'a> {
	link: &'a Link,
	cbs: ListenerLocalCallbacks,
}

/// Link information borrowed for the duration of an info callback.
#[repr(transparent)]
pub struct LinkInfoRef(crate::sys::pw_link_info);

impl LinkInfoRef {
	/// Global ID of this link.
	pub fn id(&self) -> u32 {
		self.0.id
	}

	/// Global ID of the node media flows from.
	pub fn output_node_id(&self) -> u32 {
		self.0.output_node_id
	}

	/// Global ID of the port media flows from.
	pub fn output_port_id(&self) -> u32 {
		self.0.output_port_id
	}

	/// Global ID of the node media flows to.
	pub fn input_node_id(&self) -> u32 {
		self.0.input_node_id
	}

	/// Global ID of the port media flows to.
	pub fn input_port_id(&self) -> u32 {
		self.0.input_port_id
	}

	/// Current state and any daemon error message.
	pub fn state(&self) -> LinkState<'_> {
		match self.0.state {
			// SAFETY: a non-NULL `error` is a C string that lives as long as this info.
			crate::sys::PW_LINK_STATE_ERROR => LinkState::Error(unsafe { crate::lossy(self.0.error) }),
			crate::sys::PW_LINK_STATE_UNLINKED => LinkState::Unlinked,
			crate::sys::PW_LINK_STATE_INIT => LinkState::Init,
			crate::sys::PW_LINK_STATE_NEGOTIATING => LinkState::Negotiating,
			crate::sys::PW_LINK_STATE_ALLOCATING => LinkState::Allocating,
			crate::sys::PW_LINK_STATE_PAUSED => LinkState::Paused,
			crate::sys::PW_LINK_STATE_ACTIVE => LinkState::Active,
			raw => LinkState::Unknown(raw),
		}
	}

	/// Fields updated by this event.
	pub fn change_mask(&self) -> LinkChangeMask {
		LinkChangeMask::from_bits_retain(self.0.change_mask)
	}

	/// Negotiated format, if supplied in this event.
	pub fn format(&self) -> Option<&Pod> {
		// SAFETY: a non-NULL `format` is a complete pod that lives as long as this info.
		(!self.0.format.is_null()).then(|| unsafe { Pod::from_raw(self.0.format) })
	}

	/// Link properties, if supplied in this event.
	pub fn props(&self) -> Option<&DictRef> {
		// SAFETY: a non-NULL `props` is a dictionary that lives as long as this info, and
		// `DictRef` is `repr(transparent)` over it.
		ptr::NonNull::new(self.0.props.cast::<DictRef>()).map(|ptr| unsafe { ptr.as_ref() })
	}
}

impl fmt::Debug for LinkInfoRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("LinkInfoRef")
			.field("id", &self.id())
			.field("output-node-id", &self.output_node_id())
			.field("output-port-id", &self.output_port_id())
			.field("input-node-id", &self.input_node_id())
			.field("input-port-id", &self.input_port_id())
			.field("change-mask", &self.change_mask())
			.field("state", &self.state())
			.field("props", &self.props())
			.finish()
	}
}

bitflags! {
	/// Fields updated in a link info event.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct LinkChangeMask: u64 {
		/// Link state changed.
		const STATE = crate::sys::PW_LINK_CHANGE_MASK_STATE as u64;
		/// Negotiated format changed.
		const FORMAT = crate::sys::PW_LINK_CHANGE_MASK_FORMAT as u64;
		/// Link properties changed.
		const PROPS = crate::sys::PW_LINK_CHANGE_MASK_PROPS as u64;
	}
}

/// A link's lifecycle state.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkState<'a> {
	/// The link failed, with the daemon message converted lossily to UTF-8.
	Error(Cow<'a, str>),
	/// The ports are no longer linked.
	Unlinked,
	/// The link is initialized.
	Init,
	/// The ports are negotiating a format.
	Negotiating,
	/// The ports are allocating buffers.
	Allocating,
	/// The link is ready but no media flows.
	Paused,
	/// Media flows.
	Active,
	/// A state this crate doesn't name, carrying the daemon's raw value.
	Unknown(i32),
}

/// An owned listener for link events.
///
/// This is created by [`LinkListenerLocalBuilder`] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its proxy, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct LinkListener {
	_registration: Registration<crate::sys::pw_link_events, ListenerLocalCallbacks>,
}

impl Listener for LinkListener {}

impl<'a> LinkListenerLocalBuilder<'a> {
	/// Set the link `info` event callback of the listener.
	///
	/// # Callback parameters
	/// `info`: Info about the link.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::link::Link;
	/// # fn example(link: Link) {
	/// let link_listener = link.add_listener_local()
	///     .info(|info| println!("New link info: {info:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn info<F>(mut self, info: F) -> Self
	where
		F: Fn(&LinkInfoRef) + 'static,
	{
		self.cbs.info = Some(Box::new(info));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> LinkListener {
		unsafe extern "C" fn link_events_info(data: *mut c_void, info: *const crate::sys::pw_link_info) {
			// libpipewire never emits a NULL info, so skipping one costs nothing.
			let Some(info) = ptr::NonNull::new(info.cast_mut()) else {
				return;
			};
			// SAFETY: `info` is live for this event, `LinkInfoRef` is `repr(transparent)` over
			// it, and `data` is the pointer `Registration` passed.
			unsafe {
				let info = info.cast::<LinkInfoRef>().as_ref();
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.info {
						cb(info)
					}
				});
			}
		}

		// SAFETY: a zeroed table is an empty one, whose callbacks are all `None`.
		let mut e: crate::sys::pw_link_events = unsafe { mem::zeroed() };
		e.version = crate::sys::PW_VERSION_LINK_EVENTS;
		if self.cbs.info.is_some() {
			e.info = Some(link_events_info);
		}

		let proxy = self.link.proxy.as_ptr();
		// SAFETY: the proxy dispatches `e` with the callbacks' pointer on this thread.
		let registration = unsafe {
			Registration::new(e, self.cbs, ptr::NonNull::new(proxy), |hook, events, data| {
				spa_interface_call_method!(
					proxy,
					crate::sys::pw_link_methods,
					add_listener,
					hook.cast(),
					events,
					data
				);
			})
		};

		LinkListener {
			_registration: registration,
		}
	}
}

#[cfg(test)]
mod test;
