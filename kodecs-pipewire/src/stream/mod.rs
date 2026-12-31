// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Streams are higher-level objects providing a convenient way to send and receive data streams to/from PipeWire.
//!
//! Choose [`InputStream`] for capture or [`OutputStream`] for playback. Each fixes the direction
//! for every connection, including after a disconnect.
//!
//! ```no_run
//! # use kodecs_pipewire::{Error, core::CoreRc, properties::PropertiesBox, spa::pod::Pod};
//! use kodecs_pipewire::stream::{Connect, InputStream, StreamFlags};
//!
//! # fn capture(core: CoreRc, format: &Pod) -> Result<(), Error> {
//! let stream = InputStream::new(core, "capture", PropertiesBox::new())?;
//! let listener = stream.add_listener_local()
//!     .process(|input| {
//!         if let Some(buffer) = input.dequeue_buffer() {
//!             println!("{} planes", buffer.datas().len());
//!         }
//!     })
//!     .register();
//! stream.connect(Connect {
//!     flags: StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
//!     params: &[format],
//!     ..Default::default()
//! })?;
//! // Keep the stream and listener alive while driving the main loop.
//! # Ok(())
//! # }
//! ```
//!
//! This module contains wrappers for [`pw_stream`](https://docs.pipewire.org/group__pw__stream.html) and related items.

use crate::buffer::{Buffer, Pool, assert_none_dequeued};
use crate::listener::{Registration, dispatch};
use crate::spa::param::ParamType;
use crate::spa::pod::Pod;
use crate::spa::utils::result::SpaResult;
use crate::{error::Error, properties::PropertiesBox};
use bitflags::bitflags;
use std::{cell::Cell, ffi::CString, fmt::Debug, marker::PhantomData, mem, os, ptr};

/// The lifetime of a stream's node, which libpipewire does not expose.
#[derive(Clone, Copy, PartialEq)]
enum Node {
	/// `connect` is running and emitting events, and may not have created the node yet.
	Connecting,
	/// `connect` created the node, which `is_driving`, `trigger_process`, `flush`, and
	/// `set_control` dereference.
	Created,
	/// `disconnect` is still running, even if it has already emitted `Unconnected`.
	Disconnecting,
	/// The stream is being destroyed, which disconnects it and emits events first.
	Destroying,
}

thread_local! {
	// clear_buffers emits remove_buffer before unmapping each buffer. Dispatching more events
	// here could reenter clear_buffers and unmap the same memory twice.
	static REMOVING: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn assert_can_iterate() {
	assert_none_dequeued("run a loop");
	assert_not_removing("run a loop");
}

fn assert_not_removing(action: &str) {
	assert!(REMOVING.get() == 0, "cannot {action} inside remove_buffer");
}

/// Counts nested callbacks until dropped.
struct Calling<'a>(&'a Cell<usize>);

impl<'a> Calling<'a> {
	fn enter(depth: &'a Cell<usize>) -> Self {
		depth.set(depth.get().saturating_add(1));
		Self(depth)
	}
}

impl Drop for Calling<'_> {
	fn drop(&mut self) {
		self.0.set(self.0.get().saturating_sub(1));
	}
}

/// Dispatch a stream event to `data`'s callbacks, on the thread that registered them, with the
/// stream marked as calling until their environment, which `f` may release, is gone.
///
/// # Safety
/// As [`dispatch`], for a [`ListenerLocalCallbacks`].
unsafe fn call<D, R>(data: *mut os::raw::c_void, f: impl FnOnce(&ListenerLocalCallbacks<D>) -> R) -> R {
	let callbacks = data.cast_const().cast::<ListenerLocalCallbacks<D>>();
	// SAFETY: the registration holding the callbacks is alive while PipeWire dispatches to them,
	// and these fields never change.
	let (owner, stream) = unsafe { ((*callbacks).owner, (*callbacks).stream) };
	if std::thread::current().id() != owner {
		// A node on a data loop would run these `!Send` callbacks on its thread. `connect`
		// refuses one, so this is a backstop.
		eprintln!("kodecs-pipewire: a stream callback ran off its thread; refuse non-main node loops");
		std::process::abort();
	}
	// SAFETY: events stop when the stream is destroyed, which waits for this callback to return.
	let _calling = Calling::enter(unsafe { &stream.as_ref().calling });
	// SAFETY: as the caller promises.
	unsafe { dispatch(data, f) }
}

/// libpipewire's `EBUSY`, for a stream that is busy connecting, connected, or emitting events.
fn busy() -> Error {
	crate::spa::utils::result::Error::new(libc::EBUSY).into()
}

/// `EINVAL`, as `set_control` returns, for more params than libpipewire's `u32` count holds.
fn too_many() -> Error {
	crate::spa::utils::result::Error::new(libc::EINVAL).into()
}

/// `ENOTCONN`, for a call that needs the node `connect` creates.
fn not_connected() -> Error {
	crate::spa::utils::result::Error::new(libc::ENOTCONN).into()
}

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;

/// Connection and processing state of a stream.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum StreamState {
	/// The stream failed, with a diagnostic message.
	Error(String),
	/// No connection to the graph.
	Unconnected,
	/// Connection or format negotiation is in progress.
	Connecting,
	/// Connected but not processing buffers.
	Paused,
	/// Transferring buffers.
	Streaming,
}

impl StreamState {
	pub(crate) fn from_raw(state: crate::sys::pw_stream_state, error: *const os::raw::c_char) -> Self {
		match state {
			crate::sys::PW_STREAM_STATE_UNCONNECTED => StreamState::Unconnected,
			crate::sys::PW_STREAM_STATE_CONNECTING => StreamState::Connecting,
			crate::sys::PW_STREAM_STATE_PAUSED => StreamState::Paused,
			crate::sys::PW_STREAM_STATE_STREAMING => StreamState::Streaming,
			_ => StreamState::Error(unsafe { crate::lossy(error) }.into_owned()),
		}
	}
}

/// Stream timing information, updated every graph cycle.
///
/// Obtained from [`Stream::time()`].
/// The [`now`](Self::now) field holds the timestamp of the last update;
/// compare it with `pw_stream_get_nsec()` to interpolate the current position.
///
/// Use the reported rate to convert ticks and delay to seconds.
///
/// For a detailed description, see [`pw_time`'s documentation](https://docs.pipewire.org/structpw__time.html#details).
#[repr(transparent)]
pub struct Time(crate::sys::pw_time);

impl Clone for Time {
	fn clone(&self) -> Self {
		Self(crate::sys::pw_time { ..self.0 })
	}
}

impl Time {
	/// The monotonic timestamp (in nanoseconds) of this report.
	pub fn now(&self) -> i64 {
		self.0.now
	}

	/// The rate of `ticks` and `delay`, usually expressed as 1/samplerate.
	pub fn rate(&self) -> crate::spa::utils::Fraction {
		self.0.rate
	}

	/// Monotonically increasing stream position in ticks.
	pub fn ticks(&self) -> u64 {
		self.0.ticks
	}

	/// Delay to device in ticks, including all filters on the path. Can be
	/// negative.
	///
	/// Convert to seconds using `delay * rate.num / rate.denom`.
	pub fn delay(&self) -> i64 {
		self.0.delay
	}

	/// Sum of queued `pw_buffer.size` fields, in units chosen by the producer (often audio frames).
	pub fn queued(&self) -> u64 {
		self.0.queued
	}

	/// Extra frames buffered in the resampler.
	pub fn buffered(&self) -> u64 {
		self.0.buffered
	}

	/// Number of buffers currently queued.
	pub fn queued_buffers(&self) -> u32 {
		self.0.queued_buffers
	}

	/// Number of buffers available to dequeue.
	pub fn avail_buffers(&self) -> u32 {
		self.0.avail_buffers
	}
}

impl Debug for Time {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Time")
			.field("now", &self.now())
			.field("rate", &self.rate())
			.field("ticks", &self.ticks())
			.field("delay", &self.delay())
			.field("queued", &self.queued())
			.field("buffered", &self.buffered())
			.field("queued_buffers", &self.queued_buffers())
			.field("avail_buffers", &self.avail_buffers())
			.finish()
	}
}

/// Capture from the graph.
#[derive(Clone, Copy, Debug)]
pub enum Input {}

/// Send data to the graph.
#[derive(Clone, Copy, Debug)]
pub enum Output {}

mod private {
	#[expect(unnameable_types, reason = "only Input and Output may select the FFI direction")]
	pub trait Sealed {
		const DIRECTION: u32;
	}
}

/// A stream's fixed direction, either [`Input`] or [`Output`].
pub trait Direction: private::Sealed + Clone + Debug + 'static {}
impl Direction for Input {}
impl Direction for Output {}
impl private::Sealed for Input {
	const DIRECTION: u32 = crate::spa::sys::SPA_DIRECTION_INPUT;
}
impl private::Sealed for Output {
	const DIRECTION: u32 = crate::spa::sys::SPA_DIRECTION_OUTPUT;
}

/// A shared capture stream.
pub type InputStream = StreamRc<Input>;
/// A shared playback stream.
pub type OutputStream = StreamRc<Output>;

/// Options for [`Stream::connect`]. By default, accept any suitable node with no flags or parameters.
#[derive(Default, Clone, Copy)]
pub struct Connect<'a> {
	/// Target node ID, or `None` to let PipeWire select one.
	pub id: Option<u32>,
	/// Mapping, routing and scheduling options.
	pub flags: StreamFlags,
	/// Parameter offers, borrowed only during the call.
	pub params: &'a [&'a Pod],
}

/// A [stream](self), without owning it, usually seen behind a `&` reference.
///
/// For the owning wrapper that can construct streams, see [`StreamRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
pub struct Stream<D> {
	direction: PhantomData<D>,
	ptr: ptr::NonNull<crate::sys::pw_stream>,
	// `None` until connected, and once disconnected.
	node: Cell<Option<Node>>,
	// How many of this stream's own callbacks are running.
	calling: Cell<usize>,
	pool: Pool,
}

impl<D: Direction> Stream<D> {
	/// Return a non-owning pointer valid only for this borrow.
	pub(crate) fn as_raw_ptr(&self) -> *mut crate::sys::pw_stream {
		self.ptr.as_ptr()
	}

	/// The leases out on this stream's buffers.
	pub(crate) fn pool(&self) -> &Pool {
		&self.pool
	}

	/// Build a listener on this thread. Callbacks may outlive their creator, even if the
	/// listener is forgotten, so move captured state into the closure.
	///
	/// ```compile_fail,E0373
	/// # use kodecs_pipewire::stream::InputStream;
	/// fn leak(stream: &InputStream) {
	///     let frames = std::cell::Cell::new(0);
	///     let listener = stream.add_listener_local().process(|_| frames.set(frames.get() + 1)).register();
	///     std::mem::forget(listener);
	/// }
	/// ```
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> ListenerLocalBuilder<'_, D> {
		ListenerLocalBuilder {
			stream: self,
			callbacks: ListenerLocalCallbacks::new(ptr::NonNull::from(self)),
		}
	}

	/// Connect in the direction chosen at construction. Callbacks may run before this call returns.
	/// Watch [`ListenerLocalBuilder::state_changed`] for completion and later errors.
	/// More than `u32::MAX` parameter PODs returns `EINVAL`.
	///
	/// Fails with [`Error::UnsupportedFlags`] for flags [`StreamFlags`] does not define, such
	/// as PipeWire's `RT_PROCESS`, which would run the `!Send` process callback on another thread.
	/// Fails with `ENOTSUP` for the same reason when PipeWire 1.1 or later puts the stream's node
	/// on a data loop instead of the main loop, as `node.loop.class` can ask from the stream's
	/// properties or PipeWire's `stream.rules` or `node.rules`. Fails with `EBUSY` while
	/// connected or while this stream is connecting, [disconnecting](Self::disconnect) or
	/// being destroyed, including during callbacks those operations emit.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn connect(&self, options: Connect<'_>) -> Result<(), Error> {
		let Connect { id, flags, params } = options;
		assert_none_dequeued("connect a stream");
		if !StreamFlags::all().contains(flags) {
			return Err(Error::UnsupportedFlags);
		}
		// libpipewire 0.3 builds a second node over a connected stream's first.
		if self.node.get().is_some() {
			return Err(busy());
		}
		let mut raw = raw_pods(params);
		let len = u32::try_from(raw.len()).map_err(|_| too_many())?;
		// libpipewire emits events while it builds the node, and a callback disconnecting
		// then would free the node it goes on to use.
		self.node.set(Some(Node::Connecting));
		let r = unsafe {
			crate::loaded().pw_stream_connect(
				self.as_raw_ptr(),
				D::DIRECTION,
				id.unwrap_or(crate::sys::PW_ID_ANY),
				flags.bits(),
				raw.as_mut_ptr(),
				len,
			)
		};

		let r = SpaResult::from_c(r).into_sync_result();
		if let Err(error) = r {
			self.node.set(None);
			return Err(error.into());
		}
		self.node.set(Some(Node::Created));
		// Only the built node knows its loop, since `node.rules` changes the node's properties and
		// not the stream's. It cannot run before the loop dispatches the daemon's replies, so
		// disconnecting now is in time.
		if !self.on_main_loop() {
			let _ = self.disconnect_node();
			return Err(unsupported_loop());
		}
		Ok(())
	}

	/// Whether the connected stream's node, and so its callbacks, runs on its context's main loop.
	fn on_main_loop(&self) -> bool {
		// PipeWire before 1.1 has neither the getter nor per-node loops, and runs every
		// callback of a stream without `RT_PROCESS` on the main loop.
		let Some(data_loop) = crate::loader::stream_get_data_loop() else {
			return true;
		};
		let api = crate::loaded();
		// SAFETY: the stream is live, and its core and context outlive it.
		unsafe {
			let context = api.pw_core_get_context(api.pw_stream_get_core(self.as_raw_ptr()));
			data_loop(self.as_raw_ptr()) == api.pw_context_get_main_loop(context)
		}
	}

	/// Fail with `ENOTCONN` unless `connect` created the node.
	fn require_node(&self) -> Result<(), Error> {
		match self.node.get() {
			Some(Node::Created) => Ok(()),
			_ => Err(not_connected()),
		}
	}

	/// Fail with `EBUSY` once the stream is being destroyed, when libpipewire is freeing what a
	/// callback's call would use.
	fn require_live(&self) -> Result<(), Error> {
		match self.node.get() {
			Some(Node::Destroying) => Err(busy()),
			_ => Ok(()),
		}
	}

	/// Submit new parameter PODs. Returns `EINVAL` for more than `u32::MAX` entries or propagates a PipeWire error.
	///
	/// Call from the `param_changed` callback to negotiate a new set of
	/// parameters for the stream.
	///
	/// Fails with `EBUSY` while the stream is being destroyed, including during callbacks that emits.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	// FIXME: high-level API for params
	pub fn update_params(&self, params: &[&Pod]) -> Result<(), Error> {
		assert_none_dequeued("update stream params");
		self.require_live()?;
		let mut raw = raw_pods(params);
		let len = u32::try_from(raw.len()).map_err(|_| too_many())?;
		let r = unsafe { crate::loaded().pw_stream_update_params(self.as_raw_ptr(), raw.as_mut_ptr(), len) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Request activation or deactivation, propagating any PipeWire error.
	///
	/// Fails with `EBUSY` while the stream is being destroyed, including during callbacks that emits.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_active(&self, active: bool) -> Result<(), Error> {
		assert_none_dequeued("activate a stream");
		self.require_live()?;
		let r = unsafe { crate::loaded().pw_stream_set_active(self.as_raw_ptr(), active) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Take a Buffer from the Stream
	///
	/// Removes a buffer from the stream. If this is an input stream the buffer
	/// will contain data ready to process. If this is an output stream it can
	/// be filled. [`Process::dequeue_buffer`] is the safe form.
	///
	/// # Safety
	///
	/// The pointer returned could be NULL if no buffer is available. The buffer
	/// should be returned to the stream once processing is complete. Its data stays
	/// mapped only until the stream disconnects, renegotiates, or is destroyed, which
	/// can happen whenever the loop iterates.
	pub(crate) unsafe fn dequeue_raw_buffer(&self) -> *mut crate::sys::pw_buffer {
		unsafe { crate::loaded().pw_stream_dequeue_buffer(self.as_raw_ptr()) }
	}

	/// Return a Buffer to the Stream
	///
	/// Give back a buffer once processing is complete. Use this to queue up a
	/// frame for an output stream, or return the buffer to the pool ready to
	/// receive new data for an input stream.
	///
	/// # Safety
	///
	/// The buffer pointer should be one obtained from this stream instance by
	/// a call to [Self::dequeue_raw_buffer()].
	pub(crate) unsafe fn queue_raw_buffer(&self, buffer: *mut crate::sys::pw_buffer) {
		unsafe {
			crate::loaded().pw_stream_queue_buffer(self.as_raw_ptr(), buffer);
		}
	}

	/// Disconnect the stream
	///
	/// Fails with `EBUSY` while connecting, disconnecting, being destroyed or running one of
	/// this stream's callbacks, since libpipewire can still be using the node. Dropping the
	/// stream's last owner in a callback destroys it once the callback returns.
	///
	/// Wait until this call returns to [reconnect](Self::connect). Reconnecting from its
	/// `remove_buffer` or `state_changed` callbacks fails with `EBUSY`, even in the
	/// [`Unconnected`](StreamState::Unconnected) state.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`], which disconnecting would unmap.
	pub fn disconnect(&self) -> Result<(), Error> {
		assert_none_dequeued("disconnect a stream");
		if !matches!(self.node.get(), None | Some(Node::Created)) || self.calling.get() > 0 {
			return Err(busy());
		}
		self.disconnect_node()
	}

	/// Also used to tear down a node that `connect` cannot keep on the main loop.
	fn disconnect_node(&self) -> Result<(), Error> {
		struct ClearNode<'a>(&'a Cell<Option<Node>>);

		impl Drop for ClearNode<'_> {
			fn drop(&mut self) {
				self.0.set(None);
			}
		}

		// Keep connect from building a second node until the last callback has returned.
		self.node.set(Some(Node::Disconnecting));
		let _clear = ClearNode(&self.node);
		let r = unsafe { crate::loaded().pw_stream_disconnect(self.as_raw_ptr()) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Put the stream in its error state with a negative errno `res`, such as `-libc::EIO`.
	///
	/// # Errors
	/// [`Error::InteriorNul`] when `error` holds a NUL byte, `EINVAL` when `res` is not
	/// negative, which libpipewire would ignore, and `EBUSY` while the stream is being destroyed,
	/// including during callbacks that emits.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_error(&self, res: i32, error: &str) -> Result<(), Error> {
		let error = CString::new(error)?;
		assert_none_dequeued("set a stream error");
		if res >= 0 {
			return Err(crate::spa::utils::result::Error::new(libc::EINVAL).into());
		}
		self.require_live()?;
		unsafe {
			// The message is a printf format; route it through `%s` so `%` stays literal.
			(crate::loaded().pw_stream_set_error)(self.as_raw_ptr(), res, c"%s".as_ptr(), error.as_ptr());
		}
		Ok(())
	}

	/// Request a flush without waiting for playback. When `drain` is `true`, the `drained` callback will
	/// be called when all data is played or recorded.
	///
	/// Fails with `ENOTCONN` until [`connect`](Self::connect) succeeds.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn flush(&self, drain: bool) -> Result<(), Error> {
		assert_none_dequeued("flush a stream");
		// libpipewire 0.3 sends the flush to the node without checking it exists.
		self.require_node()?;
		let r = unsafe { crate::loaded().pw_stream_flush(self.as_raw_ptr(), drain) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Set control values in the units of control `id`. Pass an empty slice to reset.
	/// Fails with `ENOTCONN` before connection or `EINVAL` above `u32::MAX` values.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_control(&self, id: u32, values: &[f32]) -> Result<(), Error> {
		assert_none_dequeued("set a stream control");
		let n_values = u32::try_from(values.len()).map_err(|_| crate::spa::utils::result::Error::new(libc::EINVAL))?;
		// libpipewire 0.3 sets the control on the node without checking it exists.
		self.require_node()?;
		// PipeWire's debug log reads `values[0]` even when resetting with no values.
		let reset = [0.0];
		let storage = if values.is_empty() { &reset[..] } else { values };
		let r = unsafe {
			(crate::loaded().pw_stream_set_control)(
				self.as_raw_ptr(),
				id,
				n_values,
				storage.as_ptr() as *mut f32,
				// Further `id, n_values, values` triples follow until a zero id.
				0 as std::ffi::c_uint,
			)
		};
		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	// getters

	/// Get the name of the stream.
	pub fn name(&self) -> String {
		unsafe { crate::lossy(crate::loaded().pw_stream_get_name(self.as_raw_ptr())) }.into_owned()
	}

	/// Get the current state of the stream.
	pub fn state(&self) -> StreamState {
		let mut error: *const std::os::raw::c_char = ptr::null();
		let state = unsafe { crate::loaded().pw_stream_get_state(self.as_raw_ptr(), (&mut error) as *mut *const _) };
		StreamState::from_raw(state, error)
	}

	/// Copy the stream's properties, which connecting and PipeWire's updates change.
	pub fn properties(&self) -> PropertiesBox {
		unsafe {
			let props = crate::loaded().pw_stream_get_properties(self.as_raw_ptr());
			// libpipewire returns the stream's own properties, which live as long as it.
			#[expect(clippy::expect_used, reason = "libpipewire invariant, not daemon input")]
			let props = ptr::NonNull::new(props.cast_mut()).expect("stream properties is NULL");
			props.cast::<crate::properties::Properties>().as_ref().to_owned()
		}
	}

	/// Get the node ID of the stream.
	pub fn node_id(&self) -> u32 {
		unsafe { crate::loaded().pw_stream_get_node_id(self.as_raw_ptr()) }
	}

	/// Whether the stream drives the graph, `false` until [`connect`](Self::connect) succeeds.
	pub fn is_driving(&self) -> bool {
		// PipeWire 1.x reads the node `connect` creates without checking it exists.
		self.require_node().is_ok() && unsafe { crate::loaded().pw_stream_is_driving(self.as_raw_ptr()) }
	}

	/// Start a graph cycle, failing with `ENOTCONN` until [`connect`](Self::connect) succeeds.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`] or runs a `remove_buffer` callback.
	pub fn trigger_process(&self) -> Result<(), Error> {
		assert_none_dequeued("trigger a stream");
		assert_not_removing("trigger a stream");
		// PipeWire 1.x reads the node `connect` creates without checking it exists.
		self.require_node()?;
		let r = unsafe { crate::loaded().pw_stream_trigger_process(self.as_raw_ptr()) };

		SpaResult::from_c(r).into_result()?;
		Ok(())
	}

	/// Query the time on the stream.
	///
	/// The time reported by this function is updated every graph cycle, usually
	/// from the process callback. Values such as `ticks` and `delay` are
	/// meaningful when used together with `now`: use `pw_stream_get_nsec()` to
	/// get the current timestamp and interpolate.
	///
	/// This query is RT-safe and returns a SPA error if PipeWire cannot report timing.
	pub fn time(&self) -> Result<Time, Error> {
		unsafe {
			let mut time = mem::MaybeUninit::<crate::sys::pw_time>::zeroed();

			let r = crate::loaded().pw_stream_get_time_n(
				self.as_raw_ptr(),
				time.as_mut_ptr(),
				mem::size_of::<crate::sys::pw_time>(),
			);

			SpaResult::from_c(r).into_result()?;
			Ok(Time(time.assume_init()))
		}
	}
}

/// `ENOTSUP`, for a stream whose node would run off the main loop.
fn unsupported_loop() -> Error {
	crate::spa::utils::result::Error::new(libc::ENOTSUP).into()
}

/// The C array of pod pointers: `&Pod` is a fat pointer over the pod's bytes.
fn raw_pods(params: &[&Pod]) -> Vec<*const crate::spa::sys::spa_pod> {
	params.iter().map(|pod| pod.as_raw_ptr().cast_const()).collect()
}

type StateChangedCB<D> = dyn Fn(&Stream<D>, StreamState, StreamState);
type ParamChangedCB<D> = dyn Fn(&Stream<D>, ParamType, Option<&Pod>);
type BufferCB<D> = dyn Fn(&Stream<D>, *mut crate::sys::pw_buffer);
type ProcessCB<D> = dyn Fn(&Process<'_, D>);
type DrainedCB<D> = dyn Fn(&Stream<D>);

// A callback that calls into its stream can reenter this listener.
struct ListenerLocalCallbacks<D> {
	state_changed: Option<Box<StateChangedCB<D>>>,
	param_changed: Option<Box<ParamChangedCB<D>>>,
	#[cfg(test)]
	add_buffer: Option<Box<BufferCB<D>>>,
	remove_buffer: Option<Box<BufferCB<D>>>,
	process: Option<Box<ProcessCB<D>>>,
	drained: Option<Box<DrainedCB<D>>>,
	#[cfg(test)]
	trigger_done: Option<Box<dyn Fn()>>,
	// Events stop when the stream is destroyed, so this is live whenever a callback runs.
	stream: ptr::NonNull<Stream<D>>,
	owner: std::thread::ThreadId,
}

impl<D> ListenerLocalCallbacks<D> {
	fn new(stream: ptr::NonNull<Stream<D>>) -> Self {
		Self {
			process: None,
			drained: None,
			#[cfg(test)]
			trigger_done: None,
			#[cfg(test)]
			add_buffer: None,
			param_changed: None,
			remove_buffer: None,
			state_changed: None,
			stream,
			owner: std::thread::current().id(),
		}
	}

	fn stream(&self) -> &Stream<D> {
		// SAFETY: see `stream`.
		unsafe { self.stream.as_ref() }
	}

	fn events(&self) -> crate::sys::pw_stream_events {
		unsafe extern "C" fn on_state_changed<D>(
			data: *mut os::raw::c_void,
			old: crate::sys::pw_stream_state,
			new: crate::sys::pw_stream_state,
			error: *const os::raw::c_char,
		) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					let old = StreamState::from_raw(old, error);
					let new = StreamState::from_raw(new, error);
					if let Some(cb) = &state.state_changed {
						cb(state.stream(), old, new)
					}
				})
			}
		}

		unsafe extern "C" fn on_param_changed<D>(
			data: *mut os::raw::c_void,
			id: u32,
			param: *const crate::spa::sys::spa_pod,
		) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					let param = (!param.is_null()).then(|| Pod::from_raw(param));
					if let Some(cb) = &state.param_changed {
						cb(state.stream(), ParamType::from_raw(id), param)
					}
				})
			}
		}

		#[cfg(test)]
		unsafe extern "C" fn on_add_buffer<D>(data: *mut os::raw::c_void, buffer: *mut crate::sys::pw_buffer) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.add_buffer {
						cb(state.stream(), buffer)
					}
				})
			}
		}

		unsafe extern "C" fn on_remove_buffer<D>(data: *mut os::raw::c_void, buffer: *mut crate::sys::pw_buffer) {
			// Cover dispatch itself, including captures dropped by a self-removing listener.
			REMOVING.with(|depth| {
				let _removing = Calling::enter(depth);
				unsafe {
					call(data, |state: &ListenerLocalCallbacks<D>| {
						if let Some(cb) = &state.remove_buffer {
							cb(state.stream(), buffer)
						}
					})
				}
			})
		}

		unsafe extern "C" fn on_process<D>(data: *mut os::raw::c_void) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					let process = Process { stream: state.stream() };
					if let Some(cb) = &state.process {
						crate::buffer::scope(|| cb(&process))
					}
				})
			}
		}

		unsafe extern "C" fn on_drained<D>(data: *mut os::raw::c_void) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.drained {
						cb(state.stream())
					}
				})
			}
		}

		// SAFETY: a zeroed table has no callbacks; version and the set ones follow.
		let mut events: crate::sys::pw_stream_events = unsafe { mem::zeroed() };
		events.version = crate::sys::PW_VERSION_STREAM_EVENTS;
		if self.state_changed.is_some() {
			events.state_changed = Some(on_state_changed::<D>);
		}
		if self.param_changed.is_some() {
			events.param_changed = Some(on_param_changed::<D>);
		}
		#[cfg(test)]
		if self.add_buffer.is_some() {
			events.add_buffer = Some(on_add_buffer::<D>);
		}
		if self.remove_buffer.is_some() {
			events.remove_buffer = Some(on_remove_buffer::<D>);
		}
		if self.process.is_some() {
			events.process = Some(on_process::<D>);
		}
		if self.drained.is_some() {
			events.drained = Some(on_drained::<D>);
		}
		#[cfg(test)]
		if self.trigger_done.is_some() {
			unsafe extern "C" fn on_trigger_done<D>(data: *mut os::raw::c_void) {
				// SAFETY: the listener registered this data on the main loop without RT_TRIGGER_DONE.
				unsafe {
					call(data, |state: &ListenerLocalCallbacks<D>| {
						if let Some(cb) = &state.trigger_done {
							cb()
						}
					})
				}
			}
			events.trigger_done = Some(on_trigger_done::<D>);
		}
		events
	}
}

/// A capture callback's access to the stream and its read-only buffers.
pub type InputProcess<'a> = Process<'a, Input>;
/// A playback callback's access to the stream and its writable buffers.
pub type OutputProcess<'a> = Process<'a, Output>;

/// A stream inside its [`process`](ListenerLocalBuilder::process) callback, the only place
/// a [`Buffer`] can be dequeued. It dereferences to the [`Stream`].
///
/// A buffer cannot leave the callback except as a [`Lease`](crate::buffer::Lease), since
/// PipeWire can unmap buffers whenever the loop runs on:
///
/// ```compile_fail,E0521
/// # use kodecs_pipewire::{buffer::InputBuffer, stream::InputStream};
/// # use std::cell::RefCell;
/// fn keep(stream: &InputStream, kept: &'static RefCell<Option<InputBuffer<'static>>>) {
///     let _listener = stream.add_listener_local()
///         .process(move |stream| *kept.borrow_mut() = stream.dequeue_buffer())
///         .register();
/// }
/// ```
pub struct Process<'a, D> {
	stream: &'a Stream<D>,
}

impl<D: Direction> Process<'_, D> {
	/// Take a buffer without waiting, returning `None` if none is available.
	/// Read capture data or fill playback data and set its chunk size in bytes.
	/// Dropping the buffer queues it back to the stream.
	///
	/// [`Buffer::lease`] keeps it past the callback instead.
	///
	/// While any dequeued buffer is borrowed, this thread cannot disconnect or mutate a stream,
	/// or run a loop, any of which could unmap it. Those calls panic instead.
	pub fn dequeue_buffer(&self) -> Option<Buffer<'_, D>> {
		// SAFETY: dequeued from this stream inside its callback. Only a stream connected
		// with SPA_DIRECTION_OUTPUT can yield Buffer<Output>.
		unsafe { Buffer::from_raw(self.stream.dequeue_raw_buffer(), self.stream) }
	}
}

impl<D> std::ops::Deref for Process<'_, D> {
	type Target = Stream<D>;

	fn deref(&self) -> &Self::Target {
		self.stream
	}
}

/// Build a listener with [`Stream::add_listener_local`]. Keep the [`StreamListener`] returned by
/// [`register`](Self::register) to receive events. Callbacks can reenter, so they are `Fn` and
/// mutable state needs interior mutability.
///
/// ```no_run
/// # use kodecs_pipewire::stream::OutputStream;
/// # fn listen(stream: &OutputStream) {
/// let frames = std::cell::Cell::new(0);
/// let listener = stream.add_listener_local()
///     .state_changed(|_, old, new| println!("{old:?} -> {new:?}"))
///     .process(move |stream| {
///         if let Some(buffer) = stream.dequeue_buffer() {
///             frames.set(frames.get() + buffer.requested());
///         }
///     })
///     .register();
/// # }
/// ```
///
/// ```compile_fail,E0594
/// # use kodecs_pipewire::stream::InputStream;
/// fn count(stream: &InputStream) {
///     let mut frames = 0u32;
///     let _listener = stream.add_listener_local().process(move |_| frames += 1).register();
/// }
/// ```
pub struct ListenerLocalBuilder<'a, D> {
	stream: &'a Stream<D>,
	callbacks: ListenerLocalCallbacks<D>,
}

impl<D: Direction> ListenerLocalBuilder<'_, D> {
	/// Receive the previous and new stream state.
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn state_changed(mut self, callback: impl Fn(&Stream<D>, StreamState, StreamState) + 'static) -> Self {
		self.callbacks.state_changed = Some(Box::new(callback));
		self
	}

	/// Receive the parameter type and its borrowed POD, or `None` when cleared.
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn param_changed(mut self, callback: impl Fn(&Stream<D>, ParamType, Option<&Pod>) + 'static) -> Self {
		self.callbacks.param_changed = Some(Box::new(callback));
		self
	}

	// Only the test producer allocates its own backing storage.
	#[cfg(test)]
	pub(crate) fn add_buffer(mut self, callback: impl Fn(&Stream<D>, *mut crate::sys::pw_buffer) + 'static) -> Self {
		self.callbacks.add_buffer = Some(Box::new(callback));
		self
	}

	// The lease pool must invalidate tickets before PipeWire reuses an address.
	pub(crate) fn remove_raw_buffer(
		mut self,
		callback: impl Fn(&Stream<D>, *mut crate::sys::pw_buffer) + 'static,
	) -> Self {
		self.callbacks.remove_buffer = Some(Box::new(callback));
		self
	}

	/// Called once per buffer PipeWire removes, including on disconnect and destruction.
	///
	/// The stream can stay [streaming](StreamState::Streaming) throughout a pool change.
	/// Any [lease](crate::buffer::Lease) for this buffer is already invalidated. Its descriptors
	/// stay open, but dropping it no longer queues the buffer. Make cache invalidation idempotent
	/// because removing a pool calls this once for each buffer.
	///
	/// # Panics
	/// Driving a loop on this thread from the callback, including via
	/// [`Loop::iterate`](crate::loop_::Loop::iterate), [`CoreRc::roundtrip`](crate::core::CoreRc::roundtrip), or
	/// [`Stream::trigger_process`](crate::stream::Stream::trigger_process) panics. An uncaught panic across the callback boundary aborts the process.
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn remove_buffer(self, callback: impl Fn(&Stream<D>) + 'static) -> Self {
		self.remove_raw_buffer(move |stream, _| callback(stream))
	}

	/// Process available buffers on the main loop. Use [`Process::dequeue_buffer`] and finish
	/// with the buffer before returning, or [`lease`](Buffer::lease) it to keep its descriptors.
	/// Blocking here delays the next cycle.
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn process(mut self, callback: impl Fn(&Process<'_, D>) + 'static) -> Self {
		self.callbacks.process = Some(Box::new(callback));
		self
	}

	/// Receive notification when the stream has drained.
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn drained(mut self, callback: impl Fn(&Stream<D>) + 'static) -> Self {
		self.callbacks.drained = Some(Box::new(callback));
		self
	}

	#[cfg(test)]
	pub(crate) fn trigger_done(mut self, callback: impl Fn() + 'static) -> Self {
		self.callbacks.trigger_done = Some(Box::new(callback));
		self
	}

	/// Register the callbacks on this thread.
	pub fn register(self) -> StreamListener<D> {
		let events = self.callbacks.events();
		let stream = self.stream.as_raw_ptr();
		// SAFETY: the stream dispatches `events` with the callbacks' pointer on this thread, and
		// cleans its hook list when destroyed, which `Registration` observes.
		let registration = unsafe {
			Registration::new(events, self.callbacks, None, |hook, events, data| {
				crate::loaded().pw_stream_add_listener(stream, hook, events, data)
			})
		};
		StreamListener {
			_registration: registration,
		}
	}
}

/// An owned listener for stream events.
///
/// This is created by [`stream::ListenerLocalBuilder`][ListenerLocalBuilder] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its stream, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct StreamListener<D> {
	_registration: Registration<crate::sys::pw_stream_events, ListenerLocalCallbacks<D>>,
}

impl<D> StreamListener<D> {
	/// Stop the listener from receiving any events
	///
	/// Removes the listener registration and cleans up allocated resources.
	pub fn unregister(self) {
		// do nothing, drop will clean up.
	}

	#[cfg(test)]
	pub(crate) fn linked(&self) -> bool {
		self._registration.linked()
	}
}

bitflags! {
	/// Extra flags that can be used in [`Stream::connect()`]
	///
	/// PipeWire's `RT_PROCESS` is left out: it would run the `!Send` process callback on the
	/// realtime thread.
	///
	/// ```compile_fail,E0599
	/// let _ = kodecs_pipewire::stream::StreamFlags::RT_PROCESS;
	/// ```
	///
	/// ```
	/// let _ = kodecs_pipewire::stream::StreamFlags::DRIVER;
	/// ```
	#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
	pub struct StreamFlags: u32 {
		/// Ask the session manager to connect a suitable peer.
		const AUTOCONNECT = crate::sys::PW_STREAM_FLAG_AUTOCONNECT;
		/// Start inactive until [`Stream::set_active`] enables processing.
		const INACTIVE = crate::sys::PW_STREAM_FLAG_INACTIVE;
		/// Map buffers into memory where the backing storage permits it.
		const MAP_BUFFERS = crate::sys::PW_STREAM_FLAG_MAP_BUFFERS;
		/// Drive graph cycles from this stream.
		const DRIVER = crate::sys::PW_STREAM_FLAG_DRIVER;
		/// Disable automatic format conversion.
		const NO_CONVERT = crate::sys::PW_STREAM_FLAG_NO_CONVERT;
		/// Request exclusive access to the target.
		const EXCLUSIVE = crate::sys::PW_STREAM_FLAG_EXCLUSIVE;
		/// Do not reconnect automatically when the target disappears.
		const DONT_RECONNECT = crate::sys::PW_STREAM_FLAG_DONT_RECONNECT;
		/// Have the application allocate storage in the add-buffer callback.
		#[cfg(test)]
		const ALLOC_BUFFERS = crate::sys::PW_STREAM_FLAG_ALLOC_BUFFERS;
		/// Schedule output only when [`Stream::trigger_process`] is called.
		const TRIGGER = crate::sys::PW_STREAM_FLAG_TRIGGER;
	}
}

#[cfg(test)]
mod test;
