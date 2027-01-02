//! A CUDA device whose memory is on the heap, so copies run, and are bounds-checked, without a
//! driver.

use std::{
	cell::Cell,
	collections::{BTreeMap, BTreeSet},
	ptr::NonNull,
	sync::{
		Arc, Mutex,
		atomic::{AtomicPtr, AtomicUsize, Ordering},
	},
};

use cudarc::driver::sys::{CUDA_MEMCPY2D, CUcontext, CUevent, CUmemorytype, CUstream};

use super::Status;
use super::{Buffer, Device, Error, Raw, Size, Stream, lock};

/// The context every mock device has unless [`Mock::other`] gives it another.
pub(crate) const CONTEXT: CUcontext = std::ptr::without_provenance_mut(0xc0de);

/// Process-unique handles so an event or stream from one mock device never collides with another's.
static NEXT_STREAM: AtomicUsize = AtomicUsize::new(0x100);
static NEXT_EVENT: AtomicUsize = AtomicUsize::new(1);

thread_local! {
	static CURRENT: Cell<CUcontext> = const { Cell::new(std::ptr::null_mut()) };
}

/// Lifecycle state of one mock CUDA event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventState {
	/// Created or synchronized; safe to record or destroy.
	Idle,
	/// Recorded on a stream and not yet synchronized; `waiters` streams have waited on it.
	/// Re-recording or destroying in this state is a bug.
	Pending { waiters: usize },
	/// A driver call on this event failed; cannot be re-recorded or waited on, may only be destroyed.
	Failed,
}

pub(crate) struct Mock {
	ordinal: usize,
	context: usize,
	pub(crate) memory: Mutex<Memory>,
}

#[derive(Default)]
pub(crate) struct Memory {
	/// Monotonic mock addresses make use after free visible even after another allocation.
	next_address: u64,
	/// Live allocations by address.
	allocations: BTreeMap<u64, Vec<u8>>,
	/// Allocations ever made.
	pub(crate) allocated: usize,
	/// Streams created and not destroyed.
	pub(crate) streams: usize,
	live_streams: BTreeSet<usize>,
	/// Events created and not destroyed, with their lifecycle states.
	pub(crate) events: BTreeMap<usize, EventState>,
	/// Total events created on this device.
	pub(crate) created_events: usize,
	/// Page-locked allocations not freed, by address, with their sizes.
	pub(crate) pinned: BTreeMap<usize, (AtomicPtr<u8>, usize)>,
	/// The streams made to wait for an event, in order.
	pub(crate) ordered: Vec<usize>,
	/// The next calls to fail, by name.
	pub(crate) fail: Vec<&'static str>,
	/// Fail the bind for unmapping, after the event wait succeeded.
	pub(crate) fail_bind_after_event: bool,
	/// Panic in the next copy.
	pub(crate) panic: bool,
}

impl Mock {
	/// A device no other test shares, since NVDEC's answers are cached by ordinal.
	pub(crate) fn new() -> Arc<Self> {
		Self::with_context(CONTEXT.addr())
	}

	/// A device with another context.
	pub(crate) fn other() -> Arc<Self> {
		Self::with_context(CONTEXT.addr() + 1)
	}

	/// A device for one fuzz input. They share an ordinal, so that the cache of NVDEC's answers does
	/// not grow with every input.
	pub(crate) fn fuzz() -> Arc<Self> {
		Self::with_ordinal(CONTEXT.addr(), usize::MAX)
	}

	fn with_context(context: usize) -> Arc<Self> {
		static ORDINAL: AtomicUsize = AtomicUsize::new(0);
		Self::with_ordinal(context, ORDINAL.fetch_add(1, Ordering::Relaxed))
	}

	fn with_ordinal(context: usize, ordinal: usize) -> Arc<Self> {
		Arc::new(Self {
			ordinal,
			context,
			memory: Mutex::default(),
		})
	}

	pub(crate) fn shared(self: &Arc<Self>) -> Arc<dyn Device> {
		self.clone()
	}

	pub(crate) fn is_current(&self) -> bool {
		CURRENT.get() == self.context()
	}

	/// Live allocations.
	pub(crate) fn live(&self) -> usize {
		lock(&self.memory).allocations.len()
	}

	/// Refuse the next `call`.
	pub(crate) fn refuse(&self, call: &'static str) {
		lock(&self.memory).fail.push(call);
	}

	/// Fail unless everything the device handed out was given back.
	pub(crate) fn assert_released(&self) {
		let memory = lock(&self.memory);
		let left = (
			memory.allocations.len(),
			memory.pinned.len(),
			memory.streams,
			memory.events.len(),
		);
		assert_eq!(left, (0, 0, 0, 0), "allocations, pinned, streams, and events left");
	}

	/// Free what driver failures leaked on purpose, so that it does not pile up over many inputs.
	///
	/// # Safety
	///
	/// Every [`Pinned`](super::Pinned) of this device must be gone.
	pub(crate) unsafe fn scrap(&self) {
		let mut memory = lock(&self.memory);
		memory.allocations.clear();
		memory.events.clear();
		for (_, (address, len)) in std::mem::take(&mut memory.pinned) {
			// SAFETY: `alloc_host` made it from a box of this length, it was not freed before, and the
			// caller vouches that nothing can reach it.
			unsafe { free_pinned(address, len) };
		}
	}

	/// Allocate `bytes`.
	pub(crate) fn hold(&self, bytes: Vec<u8>) -> u64 {
		let mut memory = lock(&self.memory);
		memory.allocated += 1;
		// Keep small mock allocations representable by NVENC's pointer even on armv7.
		let address = memory.next_address + 256;
		memory.next_address = address + (bytes.len() as u64).next_multiple_of(256);
		memory.allocations.insert(address, bytes);
		address
	}

	/// Free the allocation at `address`, returning what it held.
	pub(crate) fn release(&self, address: u64) -> Vec<u8> {
		lock(&self.memory)
			.allocations
			.remove(&address)
			.expect("freed memory that is not allocated")
	}

	/// A buffer over a new allocation holding `bytes`, as [`Buffer::from_raw`] makes one.
	pub(crate) fn wrap(self: &Arc<Self>, size: Size, pitch: u32, bytes: Vec<u8>) -> Buffer {
		struct Owner(Arc<Mock>, u64);
		impl Drop for Owner {
			fn drop(&mut self) {
				self.0.release(self.1);
			}
		}
		let address = self.hold(bytes);
		let raw = Raw { address, size, pitch };
		raw.check().unwrap();
		Buffer::external(self.shared(), raw, Owner(self.clone(), address))
	}

	fn call(&self, name: &'static str) -> Result<(), Error> {
		lock(&self.memory).fail_if(name)
	}
}

/// # Safety
///
/// `address` must come from [`Mock::alloc_host`] with this `len`, and nothing may use it again.
unsafe fn free_pinned(address: AtomicPtr<u8>, len: usize) {
	// SAFETY: the caller vouches that it is the box `alloc_host` leaked.
	drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(address.into_inner(), len)) });
}

impl Memory {
	fn fail_if(&mut self, name: &'static str) -> Result<(), Error> {
		match self.fail.iter().position(|call| *call == name) {
			Some(index) => {
				self.fail.remove(index);
				Err(Error::Call {
					call: name,
					status: Status(999),
				})
			}
			None => Ok(()),
		}
	}

	fn owns_stream(&self, stream: CUstream) -> bool {
		stream == Stream::DEFAULT || stream == Stream::PER_THREAD || self.live_streams.contains(&stream.addr())
	}

	/// The `len` bytes at `address`, which must all lie in one allocation.
	fn bytes(&mut self, address: u64, len: usize) -> &mut [u8] {
		let (base, bytes) = self
			.allocations
			.range_mut(..=address)
			.next_back()
			.expect("an address in no allocation");
		let offset = usize::try_from(address - base).unwrap();
		&mut bytes[offset..offset + len]
	}
}

impl Device for Mock {
	fn ordinal(&self) -> usize {
		self.ordinal
	}

	fn context(&self) -> CUcontext {
		std::ptr::without_provenance_mut(self.context)
	}

	fn bind(&self) -> Result<(), Error> {
		self.call("bind")?;
		CURRENT.set(self.context());
		Ok(())
	}

	unsafe fn alloc(&self, len: usize) -> Result<u64, Error> {
		self.call("alloc")?;
		// What a fresh allocation holds is unspecified, so make it wrong for any picture.
		Ok(self.hold(vec![0xEE; len]))
	}

	unsafe fn free(&self, address: u64) {
		self.release(address);
	}

	unsafe fn alloc_host(&self, len: usize) -> Result<NonNull<u8>, Error> {
		self.call("alloc_host")?;
		let address = NonNull::new(Box::into_raw(vec![0xEE_u8; len].into_boxed_slice()).cast::<u8>()).unwrap();
		let pinned = (AtomicPtr::new(address.as_ptr()), len);
		lock(&self.memory).pinned.insert(address.addr().get(), pinned);
		Ok(address)
	}

	unsafe fn free_host(&self, address: NonNull<u8>, len: usize) {
		let held = lock(&self.memory).pinned.remove(&address.addr().get());
		let (address, held) = held.expect("freed page-locked memory that is not allocated");
		assert_eq!(held, len, "freed page-locked memory of another size");
		// SAFETY: `alloc_host` made it from a box of this length, and it was not freed before.
		unsafe { free_pinned(address, len) };
	}

	unsafe fn create_stream(&self) -> Result<CUstream, Error> {
		assert!(self.is_current(), "created a stream in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		memory.fail_if("create_stream")?;
		let stream = NEXT_STREAM.fetch_add(1, Ordering::Relaxed);
		memory.live_streams.insert(stream);
		memory.streams += 1;
		Ok(std::ptr::without_provenance_mut(stream))
	}

	unsafe fn destroy_stream(&self, stream: CUstream) {
		assert!(self.is_current(), "destroyed a stream in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		assert!(
			memory.live_streams.remove(&stream.addr()),
			"destroyed an unknown stream"
		);
		memory.streams -= 1;
	}

	unsafe fn copy(&self, copy: &CUDA_MEMCPY2D, _: CUstream) -> Result<(), Error> {
		self.call("copy_async")?;
		// SAFETY: this mock completes every copy immediately.
		unsafe { self.copy_rows(copy) }
	}

	unsafe fn copy_from_host(&self, copy: &CUDA_MEMCPY2D) -> Result<(), Error> {
		assert_eq!(copy.srcMemoryType, CUmemorytype::CU_MEMORYTYPE_HOST);
		assert_eq!(copy.dstMemoryType, CUmemorytype::CU_MEMORYTYPE_DEVICE);
		// SAFETY: the caller vouches for both memory ranges.
		unsafe { self.copy_rows(copy) }
	}

	unsafe fn synchronize(&self, stream: CUstream) -> Result<(), Error> {
		if stream == super::Stream::DEFAULT {
			self.call("synchronize_default")?;
		}
		self.call("synchronize")
	}

	unsafe fn create_event(&self) -> Result<CUevent, Error> {
		assert!(self.is_current(), "created an event in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		memory.fail_if("create_event")?;
		memory.created_events += 1;
		let event = NEXT_EVENT.fetch_add(1, Ordering::Relaxed);
		memory.events.insert(event, EventState::Idle);
		Ok(std::ptr::without_provenance_mut(event))
	}

	unsafe fn destroy_event(&self, event: CUevent) {
		assert!(self.is_current(), "destroyed an event in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		let destroyed = memory
			.events
			.remove(&event.addr())
			.expect("destroyed an unknown event or one from another CUDA context");
		if !std::thread::panicking() {
			assert!(
				!matches!(destroyed, EventState::Pending { .. }),
				"destroyed an event before its work finished ({destroyed:?})"
			);
		}
	}

	unsafe fn record_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error> {
		assert!(self.is_current(), "recorded an event in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		assert!(
			memory.owns_stream(stream),
			"recorded an event on a stream from another CUDA context"
		);
		let state = *memory
			.events
			.get(&event.addr())
			.expect("recorded an unknown event or one from another CUDA context");
		assert_eq!(
			state,
			EventState::Idle,
			"re-recorded an event that is not idle ({state:?})"
		);
		match memory.fail_if("record_event") {
			Ok(()) => {
				memory.events.insert(event.addr(), EventState::Pending { waiters: 0 });
				Ok(())
			}
			Err(error) => {
				memory.events.insert(event.addr(), EventState::Failed);
				Err(error)
			}
		}
	}

	unsafe fn synchronize_event(&self, event: CUevent) -> Result<(), Error> {
		assert!(self.is_current(), "synchronized an event in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		let state = *memory
			.events
			.get(&event.addr())
			.expect("synchronized an unknown event or one from another CUDA context");
		assert!(
			matches!(state, EventState::Pending { .. }),
			"synchronized an event that is not pending ({state:?})"
		);
		match memory.fail_if("synchronize_event") {
			Ok(()) => {
				memory.events.insert(event.addr(), EventState::Idle);
				if std::mem::take(&mut memory.fail_bind_after_event) {
					memory.fail.push("bind");
				}
				Ok(())
			}
			Err(error) => {
				memory.events.insert(event.addr(), EventState::Failed);
				Err(error)
			}
		}
	}

	unsafe fn wait_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error> {
		assert!(self.is_current(), "waited on an event in the wrong CUDA context");
		let mut memory = lock(&self.memory);
		assert!(
			memory.owns_stream(stream),
			"waited on an event from a stream of another CUDA context"
		);
		let state = *memory
			.events
			.get(&event.addr())
			.expect("waited on an unknown event or one from another CUDA context");
		let EventState::Pending { waiters } = state else {
			panic!("waited for an event that is not pending ({state:?})");
		};
		match memory.fail_if("wait_event") {
			Ok(()) => {
				memory
					.events
					.insert(event.addr(), EventState::Pending { waiters: waiters + 1 });
				memory.ordered.push(stream.addr());
				Ok(())
			}
			Err(error) => {
				memory.events.insert(event.addr(), EventState::Failed);
				Err(error)
			}
		}
	}
}

impl Mock {
	unsafe fn copy_rows(&self, copy: &CUDA_MEMCPY2D) -> Result<(), Error> {
		self.call("copy")?;
		let mut memory = lock(&self.memory);
		if std::mem::take(&mut memory.panic) {
			panic!("the copy panicked");
		}
		// From the first row's start to the last one's end.
		let span = |pitch: usize| (copy.Height - 1) * pitch + copy.WidthInBytes;
		let source = match copy.srcMemoryType {
			CUmemorytype::CU_MEMORYTYPE_DEVICE => memory.bytes(copy.srcDevice, span(copy.srcPitch)).to_vec(),
			// SAFETY: the caller passes initialized host memory for every row.
			_ => unsafe { std::slice::from_raw_parts(copy.srcHost.cast(), span(copy.srcPitch)) }.to_vec(),
		};
		let target = match copy.dstMemoryType {
			CUmemorytype::CU_MEMORYTYPE_DEVICE => memory.bytes(copy.dstDevice, span(copy.dstPitch)),
			// SAFETY: the caller passes initialized host memory for every row, and nothing else uses
			// it meanwhile.
			_ => unsafe { std::slice::from_raw_parts_mut(copy.dstHost.cast(), span(copy.dstPitch)) },
		};
		for (from, to) in source.chunks(copy.srcPitch).zip(target.chunks_mut(copy.dstPitch)) {
			to[..copy.WidthInBytes].copy_from_slice(&from[..copy.WidthInBytes]);
		}
		Ok(())
	}
}
