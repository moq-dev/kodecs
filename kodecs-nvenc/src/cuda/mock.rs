//! A CUDA device whose memory is on the heap, so copies run, and are bounds-checked, without a
//! driver.

use std::{
	collections::BTreeMap,
	sync::{
		atomic::{AtomicUsize, Ordering},
		Arc, Mutex,
	},
};

use cudarc::driver::sys::{CUcontext, CUevent, CUmemorytype, CUstream, CUDA_MEMCPY2D};

use super::{lock, Buffer, Device, Error, Raw, Size};
use crate::cuvid::Status;

/// The context every mock device has unless [`Mock::other`] gives it another.
pub(crate) const CONTEXT: CUcontext = std::ptr::without_provenance_mut(0xc0de);

const STREAM: CUstream = std::ptr::without_provenance_mut(0x57);
const EVENT: CUevent = std::ptr::without_provenance_mut(0x58);

pub(crate) struct Mock {
	ordinal: usize,
	context: usize,
	pub(crate) memory: Mutex<Memory>,
}

#[derive(Default)]
pub(crate) struct Memory {
	/// Live allocations by address, far enough apart that none can run into the next.
	allocations: BTreeMap<u64, Vec<u8>>,
	/// Allocations ever made.
	pub(crate) allocated: usize,
	/// Streams created and not destroyed.
	pub(crate) streams: usize,
	/// The next calls to fail, by name.
	pub(crate) fail: Vec<&'static str>,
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

	fn with_context(context: usize) -> Arc<Self> {
		static ORDINAL: AtomicUsize = AtomicUsize::new(0);
		Arc::new(Self {
			ordinal: ORDINAL.fetch_add(1, Ordering::Relaxed),
			context,
			memory: Mutex::default(),
		})
	}

	pub(crate) fn shared(self: &Arc<Self>) -> Arc<dyn Device> {
		self.clone()
	}

	/// Live allocations.
	pub(crate) fn live(&self) -> usize {
		lock(&self.memory).allocations.len()
	}

	/// Allocate `bytes`.
	pub(crate) fn hold(&self, bytes: Vec<u8>) -> u64 {
		let mut memory = lock(&self.memory);
		memory.allocated += 1;
		let address = memory.allocated as u64 * (1 << 40);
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
		let mut memory = lock(&self.memory);
		match memory.fail.iter().position(|call| *call == name) {
			Some(index) => {
				memory.fail.remove(index);
				Err(Error::Call {
					call: name,
					status: Status(999),
				})
			}
			None => Ok(()),
		}
	}
}

impl Memory {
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
		self.call("bind")
	}

	unsafe fn alloc(&self, len: usize) -> Result<u64, Error> {
		self.call("alloc")?;
		// What a fresh allocation holds is unspecified, so make it wrong for any picture.
		Ok(self.hold(vec![0xEE; len]))
	}

	unsafe fn free(&self, address: u64) {
		self.release(address);
	}

	unsafe fn create_stream(&self) -> Result<CUstream, Error> {
		self.call("create_stream")?;
		lock(&self.memory).streams += 1;
		Ok(STREAM)
	}

	unsafe fn destroy_stream(&self, _: CUstream) {
		lock(&self.memory).streams -= 1;
	}

	unsafe fn copy(&self, copy: &CUDA_MEMCPY2D, _: CUstream) -> Result<(), Error> {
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

	unsafe fn synchronize(&self, _: CUstream) -> Result<(), Error> {
		self.call("synchronize")
	}

	unsafe fn create_event(&self) -> Result<CUevent, Error> {
		self.call("create_event")?;
		Ok(EVENT)
	}

	unsafe fn record_event(&self, _: CUevent, _: CUstream) -> Result<(), Error> {
		self.call("record_event")?;
		// Preserve the existing fault-injection hook for a stream completion
		// failure. A real event records asynchronously and does not synchronize.
		self.call("synchronize")
	}

	unsafe fn synchronize_event(&self, _: CUevent) -> Result<(), Error> {
		self.call("synchronize_event")
	}

	unsafe fn destroy_event(&self, _: CUevent) {
		let _ = self.call("destroy_event");
	}
}
