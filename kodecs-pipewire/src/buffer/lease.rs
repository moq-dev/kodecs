//! Buffers kept past their callback, and which of them libpipewire still wants back.

use std::{
	cell::RefCell,
	fmt,
	os::fd::{AsFd, BorrowedFd, OwnedFd},
	ptr::NonNull,
};

use crate::{
	Error,
	api::{Leases, Refused},
	channel::{Receiver, Sender, channel},
	spa::buffer::{Chunk, Data, DataFlags, DataType},
	sys::pw_buffer,
};

/// A dequeued buffer kept past its callback, queued back to its stream when dropped, on any thread.
///
/// It owns a duplicate of each plane's descriptor and a copy of its layout, but never its mapped
/// bytes, which PipeWire can unmap at any time. The producer does not reuse the memory while the
/// lease lives, unless PipeWire takes the buffer back first, as it does when the stream
/// renegotiates or disconnects. The descriptors stay open even then, and dropping the lease
/// queues nothing.
///
/// Dropping it only wakes the loop, which queues the buffer the next time it runs. A stream
/// whose buffers are all leased receives no more until then.
///
/// ```
/// fn assert_send<T: Send + Sync + 'static>() {}
/// assert_send::<kodecs_pipewire::buffer::Lease>();
/// ```
pub struct Lease {
	planes: Vec<Plane>,
	ticket: Ticket,
	returns: Sender<Ticket>,
}

impl Lease {
	/// The buffer's planes, as they were when it was leased.
	pub fn planes(&self) -> &[Plane] {
		&self.planes
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		// Fails once the stream is gone, and its buffers with it.
		let _ = self.returns.send(self.ticket);
	}
}

impl fmt::Debug for Lease {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Lease")
			.field("planes", &self.planes)
			.finish_non_exhaustive()
	}
}

/// One plane of a [`Lease`]: its storage, but not its mapping.
#[derive(Debug)]
pub struct Plane {
	type_: DataType,
	flags: DataFlags,
	fd: Option<OwnedFd>,
	map_offset: u32,
	max_size: u32,
	chunk: Option<Chunk>,
}

impl Plane {
	fn new(data: &Data) -> Result<Self, Error> {
		let fd = data
			.fd()
			.map(|fd| fd.try_clone_to_owned())
			.transpose()
			.map_err(|error| crate::spa::utils::result::Error::new(error.raw_os_error().unwrap_or(libc::EIO)))?;
		Ok(Self {
			type_: data.type_(),
			flags: data.flags(),
			fd,
			map_offset: data.map_offset(),
			max_size: data.max_size(),
			chunk: data.chunk().copied(),
		})
	}

	/// How this plane is backed.
	pub fn type_(&self) -> DataType {
		self.type_
	}

	/// Access rights and mapping behavior.
	pub fn flags(&self) -> DataFlags {
		self.flags
	}

	/// The lease's own duplicate of the plane's descriptor, or `None` for a kind without one.
	pub fn fd(&self) -> Option<BorrowedFd<'_>> {
		self.fd.as_ref().map(OwnedFd::as_fd)
	}

	/// Where the plane starts within its descriptor, in bytes.
	pub fn map_offset(&self) -> u32 {
		self.map_offset
	}

	/// The plane's capacity in bytes.
	pub fn max_size(&self) -> u32 {
		self.max_size
	}

	/// The valid region of the plane, or `None` when it has no chunk.
	pub fn chunk(&self) -> Option<&Chunk> {
		self.chunk.as_ref()
	}
}

/// Names one lease for its stream's lifetime, unlike its buffer, whose address the next pool reuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
	generation: u64,
	// Carry the original pointer and its provenance back to the loop. The
	// table uses only its address, and never reconstructs a pointer from it.
	buffer: NonNull<pw_buffer>,
}

// SAFETY: a ticket is opaque off-loop. Only the owning loop can reclaim it,
// and only after matching both the generation and the still-live address.
unsafe impl Send for Ticket {}
// SAFETY: sharing a ticket never gives access to the pointee.
unsafe impl Sync for Ticket {}

/// The leases out on one stream's buffers.
///
/// Only the stream's thread touches this. A dropped [`Lease`] sends its [`Ticket`] to the
/// receiver [`new`](Self::new) returns, which that thread passes to [`reclaim`](Self::reclaim).
pub(crate) struct Pool {
	state: RefCell<Leases>,
	returns: Sender<Ticket>,
}

impl Pool {
	pub(crate) fn new() -> Result<(Self, Receiver<Ticket>), Error> {
		let (returns, returned) = channel()?;
		let state = RefCell::new(Leases::new());
		Ok((Self { state, returns }, returned))
	}

	/// Lease a dequeued buffer, which its caller must no longer queue once this succeeds.
	pub(super) fn lease(&self, buffer: NonNull<pw_buffer>, datas: &[Data]) -> Result<Lease, Error> {
		let mut planes = Vec::new();
		planes.try_reserve_exact(datas.len()).map_err(|_| Error::NoMemory)?;
		for data in datas {
			planes.push(Plane::new(data)?);
		}
		// The last fallible step. On error the planes close and Buffer::drop queues the buffer.
		let generation = self
			.state
			.borrow_mut()
			.acquire(buffer.addr().get())
			.map_err(|e| match e {
				Refused::Busy => crate::spa::utils::result::Error::new(libc::EBUSY).into(),
				Refused::Exhausted => crate::spa::utils::result::Error::new(libc::EOVERFLOW).into(),
				Refused::OutOfMemory => Error::NoMemory,
			})?;
		let ticket = Ticket { generation, buffer };
		Ok(Lease {
			planes,
			ticket,
			returns: self.returns.clone(),
		})
	}

	#[cfg(test)]
	pub(super) fn leased(&self) -> usize {
		self.state.borrow().count()
	}

	/// Forget a buffer libpipewire is about to free, so its lease queues nothing.
	pub(crate) fn remove(&self, buffer: *mut pw_buffer) {
		self.state.borrow_mut().release(buffer.addr(), None);
	}

	/// The buffer a dropped lease gives back, still dequeued, or `None` once it was removed.
	pub(crate) fn reclaim(&self, ticket: Ticket) -> Option<NonNull<pw_buffer>> {
		self.state
			.borrow_mut()
			.release(ticket.buffer.addr().get(), Some(ticket.generation))
			.then_some(ticket.buffer)
	}
}

#[cfg(test)]
mod model;
