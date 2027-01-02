//! A fixed allocation shared with VideoToolbox until the session is invalidated.
//! Only the handles and their lock live here. The Rattle pipeline assigns slots,
//! matches submissions to callbacks and releases them in submission order.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{Error, api};

pub(crate) struct Completion<T> {
	pub time: u64,
	pub decode: Option<(api::Picture, bool)>,
	pub frame: Result<Option<T>, Error>,
}

struct Slot<T> {
	time: u64,
	decode: Option<(api::Picture, bool)>,
	output: Option<Result<Option<T>, Error>>,
}

struct Queue<T> {
	pipeline: api::Pipeline,
	slots: Vec<Slot<T>>,
	fault: Option<Error>,
}

struct Shared<S, T> {
	state: S,
	queue: Mutex<Queue<T>>,
}

/// One fallibly allocated, stable context. Its Vec is never resized or mutably
/// borrowed after registration, including when the owning session moves.
pub(crate) struct Sink<S, T>(Vec<Shared<S, T>>);

impl<S: Sync, T: Send> Sink<S, T> {
	pub fn new(state: S, depth: usize) -> Result<Self, Error> {
		let mut slots = Vec::new();
		slots.try_reserve_exact(depth).map_err(|_| Error::OutOfMemory)?;
		slots.resize_with(depth, || Slot {
			time: 0,
			decode: None,
			output: None,
		});
		let mut owner = Vec::new();
		owner.try_reserve_exact(1).map_err(|_| Error::OutOfMemory)?;
		owner.push(Shared {
			state,
			queue: Mutex::new(Queue {
				pipeline: api::Pipeline::new(depth),
				slots,
				fault: None,
			}),
		});
		Ok(Self(owner))
	}

	fn lock(&self) -> MutexGuard<'_, Queue<T>> {
		self.0[0].queue.lock().unwrap_or_else(PoisonError::into_inner)
	}

	#[cfg(any(test, target_vendor = "apple"))]
	pub fn context(&self) -> *mut c_void {
		self.0.as_ptr().cast_mut().cast()
	}

	pub fn full(&self, ready: usize) -> bool {
		self.lock().pipeline.full(ready)
	}

	/// Reserve before entering VT, which may call back inline. The frame refcon
	/// is an opaque integer echoed by VT, never a pointer into the slot storage.
	pub fn reserve(
		&self,
		time: u64,
		decode: Option<(api::Picture, bool)>,
		keyframe: bool,
	) -> Result<(*mut c_void, bool), Error> {
		let mut queue = self.lock();
		let (at, id, force) = queue.pipeline.reserve(keyframe).ok_or(Error::Full)?;
		let slot = &mut queue.slots[at];
		debug_assert!(slot.output.is_none());
		slot.time = time;
		slot.decode = decode;
		Ok((std::ptr::without_provenance_mut(id), force))
	}

	/// Once fenced, missing callbacks are errors rather than pending work.
	pub fn take(&self, fenced: bool) -> Result<Option<Completion<T>>, Error> {
		let mut queue = self.lock();
		if let Some(error) = queue.fault.take() {
			return Err(error);
		}
		let Some(at) = queue.pipeline.front() else {
			return Ok(None);
		};
		let Slot { time, decode, output } = &mut queue.slots[at];
		if !fenced && output.is_none() {
			return Ok(None);
		}
		let (time, decode, output) = (*time, *decode, output.take());
		queue.pipeline.release();
		let frame = output.unwrap_or(Err(Error::Output("missing callback")));
		Ok(Some(Completion { time, decode, frame }))
	}

	#[cfg(any(test, target_vendor = "apple"))]
	pub fn check_fenced(&self) -> Result<(), Error> {
		let mut queue = self.lock();
		if let Some(error) = queue.fault.take() {
			return Err(error);
		}
		// Per-frame errors stay in the queue behind earlier successful packets.
		if queue.slots.iter().filter(|slot| slot.output.is_some()).count() != queue.pipeline.len() {
			return Err(Error::Output("missing callback"));
		}
		Ok(())
	}

	/// A rejected DecodeFrame guarantees no callback. Retire its reservation
	/// without applying the unaccepted input's timeline boundary.
	pub fn reject(&self, token: *mut c_void) {
		let mut queue = self.lock();
		if let Some(at) = queue.pipeline.locate(token.addr()) {
			let slot = &mut queue.slots[at];
			slot.decode = None;
			slot.output = Some(Ok(None));
		}
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub fn complete(&self, token: *mut c_void, frame: Option<T>, keyframe: bool) {
		self.0[0].read(token.addr(), |_, _| Ok((frame, keyframe)));
	}

	#[cfg(test)]
	pub fn fail(&self, token: *mut c_void, error: Error) {
		self.0[0].read(token.addr(), |_, _| Err(error));
	}

	/// # Safety
	/// The context must be null or registered by a live sink of this type.
	#[cfg(any(test, target_vendor = "apple"))]
	#[expect(unsafe_code, reason = "a framework callback only gets a raw context pointer")]
	pub unsafe fn report(
		context: *mut c_void,
		token: *mut c_void,
		read: impl FnOnce(&S, u64) -> Result<(Option<T>, bool), Error>,
	) {
		// SAFETY: the owner keeps the context alive through the callback fence.
		let Some(shared) = (unsafe { context.cast::<Shared<S, T>>().as_ref() }) else {
			return;
		};
		shared.read(token.addr(), read);
	}
}

impl<S, T> Shared<S, T> {
	fn read(&self, id: usize, read: impl FnOnce(&S, u64) -> Result<(Option<T>, bool), Error>) {
		let time = {
			let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
			let Some(at) = queue.pipeline.locate(id) else {
				queue.fault = Some(Error::Output("unexpected callback"));
				return;
			};
			queue.slots[at].time
		};
		// Do the potentially expensive conversion outside the queue lock.
		let result = catch_unwind(AssertUnwindSafe(|| read(&self.state, time))).map_err(|payload| {
			// Dropping a panic payload can panic again.
			std::mem::forget(payload);
		});

		let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
		let Some(at) = queue.pipeline.locate(id) else {
			queue.fault = Some(Error::Output("unexpected callback"));
			return;
		};
		let status = api::report(queue.slots[at].output.is_some(), result.is_err());
		queue.slots[at].output = Some(match (status, result) {
			(api::Callback::Multiple, _) => Err(Error::Output("multiple callbacks")),
			(api::Callback::Panicked, _) | (_, Err(())) => Err(Error::Output("panicking callback")),
			(api::Callback::Accept, Ok(result)) => result.map(|(frame, keyframe)| {
				queue.pipeline.observe(id, keyframe);
				frame
			}),
		});
	}
}

#[cfg(test)]
mod test;
