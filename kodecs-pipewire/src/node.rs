// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Nodes are media processing elements that consume or produce buffers with data such as audio or
//! video.
//!
//! For receiving and consuming or producting and sending data from/to PipeWire, see
//! [streams](crate::stream).
//!
//! This module contains wrappers for [`pw_node`](crate::sys::pw_node) and related items.

use bitflags::bitflags;
use libc::c_void;
use std::pin::Pin;
use std::{ffi::CStr, ptr};
use std::{fmt, mem};

use crate::spa::{pod::Pod, spa_interface_call_method};
use crate::{
	proxy::{Listener, Proxy, ProxyT},
	types::ObjectType,
};

/// A [proxy][Proxy] to a [node](self).
#[derive(Debug)]
pub struct Node {
	proxy: Proxy,
}

impl Node {
	// TODO: add non-local version when we'll bind pw_thread_loop_start()
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> NodeListenerLocalBuilder<'_> {
		NodeListenerLocalBuilder {
			node: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Subscribe to parameter changes
	///
	/// Automatically emit [`param`](NodeListenerLocalBuilder::param) events for the `ids` when they are changed
	///
	/// # Permissions
	/// Requires [`X`](crate::permissions::PermissionFlags::X) permissions on the node.
	// FIXME: Return result?
	pub fn subscribe_params(&self, ids: &[crate::spa::param::ParamType]) {
		unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_node_methods,
				subscribe_params,
				ids.as_ptr() as *mut _,
				ids.len().try_into().unwrap()
			);
		}
	}

	/// Enumerate node parameters
	///
	/// Start enumeration of node parameters. For each param, a
	/// [`param`](NodeListenerLocalBuilder::param) event will be emitted.
	///
	/// # Permissions
	/// Requires [`X`](crate::permissions::PermissionFlags::X) permissions on the node.
	///
	/// # Parameters
	/// `seq`: a sequence number to place in the reply \
	/// `id`: the parameter id to enum, or [`None`] to allow any id \
	/// `start`: the start index or 0 for the first param \
	/// `num`: the maximum number of params to retrieve ([`u32::MAX`] may be used to retrieve all params)
	// FIXME: Add filter parameter
	// FIXME: Return result?
	pub fn enum_params(&self, seq: i32, id: Option<crate::spa::param::ParamType>, start: u32, num: u32) {
		let id = id.map(|id| id.as_raw()).unwrap_or(crate::constants::ID_ANY);

		unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_node_methods,
				enum_params,
				seq,
				id,
				start,
				num,
				std::ptr::null()
			);
		}
	}

	/// Set a parameter on the node.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) permissions on the node.
	pub fn set_param(&self, id: crate::spa::param::ParamType, flags: u32, param: &Pod) {
		unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_node_methods,
				set_param,
				id.as_raw(),
				flags,
				param.as_raw_ptr()
			);
		}
	}
}

impl ProxyT for Node {
	fn type_() -> ObjectType {
		ObjectType::Node
	}

	fn upcast(self) -> Proxy {
		self.proxy
	}

	fn upcast_ref(&self) -> &Proxy {
		&self.proxy
	}

	unsafe fn from_proxy_unchecked(proxy: Proxy) -> Self
	where
		Self: Sized,
	{
		Self { proxy }
	}
}

#[derive(Default)]
struct ListenerLocalCallbacks {
	#[allow(clippy::type_complexity, reason = "boxed callback signatures")]
	info: Option<Box<dyn Fn(&NodeInfoRef)>>,
	#[allow(clippy::type_complexity, reason = "boxed callback signatures")]
	param: Option<Box<dyn Fn(i32, crate::spa::param::ParamType, u32, u32, Option<&Pod>)>>,
}

/// A builder for registering node event callbacks.
///
/// Use [`Node::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`NodeListener`].
///
/// # Examples
/// ```
/// # use kodecs_pipewire::node::Node;
/// # use kodecs_pipewire::spa::pod::Pod;
/// # fn example(node: Node) {
/// let node_listener = node.add_listener_local()
///     .info(|info| println!("New node info: {info:?}"))
///     .param(|seq, param_type, index, next, param| {
///         println!("New node param: seq {seq}, param type {param_type:?}, index {index}, next {next}, param {:?}",
///             param.map(Pod::as_bytes));
///     })
///     .register();
/// # }
/// ```
pub struct NodeListenerLocalBuilder<'a> {
	node: &'a Node,
	cbs: ListenerLocalCallbacks,
}

#[repr(transparent)]
pub struct NodeInfoRef(crate::sys::pw_node_info);

impl NodeInfoRef {
	pub fn as_raw(&self) -> &crate::sys::pw_node_info {
		&self.0
	}

	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_node_info {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	pub fn id(&self) -> u32 {
		self.0.id
	}

	pub fn max_input_ports(&self) -> u32 {
		self.0.max_input_ports
	}

	pub fn max_output_ports(&self) -> u32 {
		self.0.max_output_ports
	}

	pub fn change_mask(&self) -> NodeChangeMask {
		NodeChangeMask::from_bits_retain(self.0.change_mask)
	}

	pub fn n_input_ports(&self) -> u32 {
		self.0.n_input_ports
	}

	pub fn n_output_ports(&self) -> u32 {
		self.0.n_output_ports
	}

	pub fn state(&self) -> NodeState<'_> {
		let raw_state = self.0.state;
		match raw_state {
			crate::sys::PW_NODE_STATE_ERROR => {
				let error = unsafe {
					let error = self.0.error;
					CStr::from_ptr(error).to_str().unwrap()
				};
				NodeState::Error(error)
			}
			crate::sys::PW_NODE_STATE_CREATING => NodeState::Creating,
			crate::sys::PW_NODE_STATE_SUSPENDED => NodeState::Suspended,
			crate::sys::PW_NODE_STATE_IDLE => NodeState::Idle,
			crate::sys::PW_NODE_STATE_RUNNING => NodeState::Running,
			_ => panic!("Invalid node state: {raw_state}"),
		}
	}

	pub fn props(&self) -> Option<&crate::spa::utils::dict::DictRef> {
		let props_ptr: *mut crate::spa::utils::dict::DictRef = self.0.props.cast();
		ptr::NonNull::new(props_ptr).map(|ptr| unsafe { ptr.as_ref() })
	}

	/// Get the param infos for the node.
	pub fn params(&self) -> &[crate::spa::param::ParamInfo] {
		unsafe {
			let params_ptr = self.0.params;

			if params_ptr.is_null() {
				&[]
			} else {
				std::slice::from_raw_parts(params_ptr as *const _, self.0.n_params.try_into().unwrap())
			}
		}
	}
}

impl fmt::Debug for NodeInfoRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("NodeInfoRef")
			.field("id", &self.id())
			.field("max-input-ports", &self.max_input_ports())
			.field("max-output-ports", &self.max_output_ports())
			.field("change-mask", &self.change_mask())
			.field("n-input-ports", &self.n_input_ports())
			.field("n-output-ports", &self.n_output_ports())
			.field("state", &self.state())
			.field("props", &self.props())
			.field("params", &self.params())
			.finish()
	}
}

bitflags! {
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct NodeChangeMask: u64 {
		const INPUT_PORTS = crate::sys::PW_NODE_CHANGE_MASK_INPUT_PORTS as u64;
		const OUTPUT_PORTS = crate::sys::PW_NODE_CHANGE_MASK_OUTPUT_PORTS as u64;
		const STATE = crate::sys::PW_NODE_CHANGE_MASK_STATE as u64;
		const PROPS = crate::sys::PW_NODE_CHANGE_MASK_PROPS as u64;
		const PARAMS = crate::sys::PW_NODE_CHANGE_MASK_PARAMS as u64;
	}
}

#[derive(Debug)]
pub enum NodeState<'a> {
	Error(&'a str),
	Creating,
	Suspended,
	Idle,
	Running,
}

/// An owned listener for node events.
///
/// This is created by [`NodeListenerLocalBuilder`] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct NodeListener {
	// Need to stay allocated while the listener is registered
	#[allow(dead_code, reason = "PipeWire holds a pointer to it")]
	events: Pin<Box<crate::sys::pw_node_events>>,
	listener: Pin<Box<crate::spa::sys::spa_hook>>,
	#[allow(dead_code, reason = "PipeWire holds a pointer to it")]
	data: Box<ListenerLocalCallbacks>,
}

impl Listener for NodeListener {}

impl Drop for NodeListener {
	fn drop(&mut self) {
		// SAFETY: the hook was linked on this thread when registered, and Drop runs once.
		unsafe { crate::spa::utils::hook::remove(&mut *self.listener) };
	}
}

impl<'a> NodeListenerLocalBuilder<'a> {
	/// Set the node `info` event callback of the listener.
	///
	/// # Callback parameters
	/// `info`: Info about the node.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::node::Node;
	/// # fn example(node: Node) {
	/// let node_listener = node.add_listener_local()
	///     .info(|info| println!("New node info: {info:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn info<F>(mut self, info: F) -> Self
	where
		F: Fn(&NodeInfoRef) + 'static,
	{
		self.cbs.info = Some(Box::new(info));
		self
	}

	/// Set the node `param` event callback of the listener.
	///
	/// This event is emitted as a result of [`enum_params`](Node::enum_params) or
	/// [`subscribe_params`](Node::subscribe_params).
	///
	/// # Callback parameters
	/// `seq`: The sequence number of the request  
	/// `param_type`: The param type  
	/// `index`: The param index  
	/// `next`: The param index of the next param  
	/// `param`: The param
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::node::Node;
	/// # use kodecs_pipewire::spa::pod::Pod;
	/// # fn example(node: Node) {
	/// let node_listener = node.add_listener_local()
	///     .param(|seq, param_type, index, next, param| {
	///         println!("New node param: seq {seq}, param type {param_type:?}, index {index}, next {next}, param {:?}",
	///             param.map(Pod::as_bytes));
	///     })
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn param<F>(mut self, param: F) -> Self
	where
		F: Fn(i32, crate::spa::param::ParamType, u32, u32, Option<&Pod>) + 'static,
	{
		self.cbs.param = Some(Box::new(param));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> NodeListener {
		unsafe extern "C" fn node_events_info(data: *mut c_void, info: *const crate::sys::pw_node_info) {
			unsafe {
				let callbacks = (data as *mut ListenerLocalCallbacks).as_ref().unwrap();
				let info = ptr::NonNull::new(info as *mut crate::sys::pw_node_info).expect("info is NULL");
				let info = info.cast::<NodeInfoRef>().as_ref();
				callbacks.info.as_ref().unwrap()(info);
			}
		}

		unsafe extern "C" fn node_events_param(
			data: *mut c_void,
			seq: i32,
			id: u32,
			index: u32,
			next: u32,
			param: *const crate::spa::sys::spa_pod,
		) {
			unsafe {
				let callbacks = (data as *mut ListenerLocalCallbacks).as_ref().unwrap();

				let id = crate::spa::param::ParamType::from_raw(id);
				let param = if !param.is_null() {
					Some(Pod::from_raw(param))
				} else {
					None
				};

				callbacks.param.as_ref().unwrap()(seq, id, index, next, param);
			}
		}

		let e = unsafe {
			let mut e: Pin<Box<crate::sys::pw_node_events>> = Box::pin(mem::zeroed());
			e.version = crate::sys::PW_VERSION_NODE_EVENTS;

			if self.cbs.info.is_some() {
				e.info = Some(node_events_info);
			}
			if self.cbs.param.is_some() {
				e.param = Some(node_events_param);
			}

			e
		};

		let (listener, data) = unsafe {
			let node = &self.node.proxy.as_ptr();

			let data = Box::into_raw(Box::new(self.cbs));
			let mut listener: Pin<Box<crate::spa::sys::spa_hook>> = Box::pin(mem::zeroed());
			let listener_ptr: *mut crate::spa::sys::spa_hook = listener.as_mut().get_unchecked_mut();

			spa_interface_call_method!(
				node,
				crate::sys::pw_node_methods,
				add_listener,
				listener_ptr.cast(),
				e.as_ref().get_ref(),
				data as *mut _
			);

			(listener, Box::from_raw(data))
		};

		NodeListener {
			events: e,
			listener,
			data,
		}
	}
}
