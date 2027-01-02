//! Every bounded history of one stream's leases, through the real [`Pool`], [`Lease`], and channel,
//! over a mock of the parts of libpipewire they rely on. Its memory is really allocated and freed,
//! so running this under Miri also checks that no lease reaches a freed buffer.

use std::{collections::VecDeque, ptr};

use klaw::{Disabled, History, ReplayCx};

use super::*;
use crate::spa::sys::spa_buffer;

/// Miri replays thousands of times slower, so it checks one buffer through the shortest history that
/// reaches every goal.
const SLOTS: usize = if cfg!(miri) { 1 } else { 2 };
const DEPTH: usize = if cfg!(miri) { 5 } else { 9 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The process callback dequeues a slot's buffer and leases it. Nothing can remove a buffer
	/// between the two, since only the loop does and the callback blocks it.
	Lease(usize),
	/// Some thread drops one of the leases it holds.
	Drop(usize),
	/// The loop wakes to the dropped leases.
	Deliver,
	/// The stream renegotiates or disconnects, replacing every buffer.
	Replace,
	/// The stream's last owner drops.
	Destroy,
}

/// Which lease has a slot's buffer, numbered in the order they were made.
type Owner = Option<usize>;

/// libpipewire's side of a stream: a fixed array of `pw_buffer`s, whose addresses every pool
/// reuses, around `spa_buffer`s it frees with their pool.
struct Mock {
	slots: [*mut pw_buffer; SLOTS],
	owners: [Owner; SLOTS],
}

impl Mock {
	fn new() -> Self {
		// SAFETY: a zeroed `pw_buffer` is one without a `spa_buffer`.
		let slots = [(); SLOTS].map(|()| Box::into_raw(Box::new(unsafe { std::mem::zeroed::<pw_buffer>() })));
		let mock = Self {
			slots,
			owners: [None; SLOTS],
		};
		mock.fill();
		mock
	}

	/// Allocate each slot's `spa_buffer`.
	fn fill(&self) {
		for &slot in &self.slots {
			// SAFETY: the slots live until `drop`, and a zeroed `spa_buffer` is an empty one.
			unsafe { (*slot).buffer = Box::into_raw(Box::new(std::mem::zeroed::<spa_buffer>())) };
		}
	}

	/// `clear_buffers`: emit `remove_buffer` for each buffer, then free it.
	fn clear(&mut self, pool: Option<&Pool>) {
		for &slot in &self.slots {
			if let Some(pool) = pool {
				pool.remove(slot);
			}
			// SAFETY: `fill` allocated it, and only this frees it.
			unsafe { drop(Box::from_raw((*slot).buffer)) };
		}
		self.owners = [None; SLOTS];
	}

	/// `pw_stream_queue_buffer`, which reads the buffer's memory, for the lease `id`.
	fn queue(&mut self, buffer: NonNull<pw_buffer>, id: usize) -> Result<(), &'static str> {
		let slot = self.slots.iter().position(|&slot| slot == buffer.as_ptr());
		let slot = slot.ok_or("ForeignBuffer")?;
		// SAFETY: the slot is live, and so is its `spa_buffer` unless the pool is wrong.
		assert_eq!(unsafe { (*(*buffer.as_ptr()).buffer).n_datas }, 0);
		match self.owners[slot].take() {
			Some(owner) if owner == id => Ok(()),
			Some(_) => Err("QueuedForAnotherLease"),
			None => Err("QueuedTwice"),
		}
	}
}

impl Drop for Mock {
	fn drop(&mut self) {
		self.clear(None);
		for slot in self.slots {
			// SAFETY: allocated in `new`, and dropped once.
			unsafe { drop(Box::from_raw(slot)) };
		}
	}
}

#[derive(Default)]
struct Seen {
	owners: [Owner; SLOTS],
	/// Leases some thread still holds.
	held: Vec<usize>,
	/// Dropped leases the loop has not seen.
	returning: VecDeque<usize>,
	destroyed: bool,
	requeued: usize,
	/// Dropped leases whose buffer was already gone.
	stale: usize,
	/// Leases dropped after their stream.
	orphaned: usize,
}

struct Model;

impl History for Model {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], seen: &Seen, out: &mut Vec<Event>) {
		out.extend((0..seen.held.len()).map(Event::Drop));
		if seen.destroyed {
			return;
		}
		out.extend((0..SLOTS).filter(|&slot| seen.owners[slot].is_none()).map(Event::Lease));
		if !seen.returning.is_empty() {
			out.push(Event::Deliver);
		}
		out.extend([Event::Replace, Event::Destroy]);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Seen, Disabled> {
		let (pool, returned) = Pool::new().unwrap();
		let mut stream = Some((pool, returned));
		let mut mock = Mock::new();
		let mut leases: Vec<Lease> = Vec::new();
		let mut seen = Seen::default();
		let mut made = 0;
		for event in history {
			match *event {
				Event::Lease(slot) => {
					let (pool, _) = stream.as_ref().ok_or(Disabled)?;
					if mock.owners[slot].is_some() {
						return Err(Disabled);
					}
					leases.push(pool.lease(NonNull::new(mock.slots[slot]).unwrap(), &[]).unwrap());
					mock.owners[slot] = Some(made);
					seen.held.push(made);
					made += 1;
				}
				Event::Drop(index) => {
					if index >= leases.len() {
						return Err(Disabled);
					}
					drop(leases.remove(index));
					let id = seen.held.remove(index);
					match stream {
						Some(_) => seen.returning.push_back(id),
						None => seen.orphaned += 1,
					}
				}
				Event::Deliver => {
					let (pool, returned) = stream.as_ref().ok_or(Disabled)?;
					for ticket in returned.drain() {
						let id = seen.returning.pop_front().expect("a lease returned twice");
						match pool.reclaim(ticket).map(|buffer| mock.queue(buffer, id)) {
							Some(Ok(())) => seen.requeued += 1,
							Some(Err(rule)) => cx.rule(Err(rule)),
							None => seen.stale += 1,
						}
					}
				}
				Event::Replace => {
					let (pool, _) = stream.as_ref().ok_or(Disabled)?;
					mock.clear(Some(pool));
					mock.fill();
				}
				Event::Destroy => {
					// The owner drops the pool's receiver at once, and with it what it had not
					// delivered. Leases keep only the sending half.
					stream.take().ok_or(Disabled)?;
					seen.returning.clear();
				}
			}
		}
		seen.owners = mock.owners;
		seen.destroyed = stream.is_none();
		Ok(seen)
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		// Every buffer out of a live stream has a lease that will give it back.
		let returns = |id: &usize| seen.held.contains(id) || seen.returning.contains(id);
		if !seen.destroyed && !seen.owners.iter().flatten().all(returns) {
			return Err("BufferLost");
		}
		Ok(())
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		// Only a destroyed stream whose leases all dropped has nothing left to do.
		match seen.destroyed && seen.held.is_empty() {
			true => Ok(()),
			false => Err("Stuck"),
		}
	}
}

/// A dropped lease queues its own buffer once, and nothing after a removal or the stream.
#[test]
fn leases_queue_only_their_own_buffers() {
	klaw::history(Model)
		.up_to(DEPTH)
		.cover("requeued", |_, seen| seen.requeued == SLOTS)
		// A stale lease returns while its slot's next buffer is leased, by address the same one.
		.cover("stale under a new lease", |_, seen| {
			seen.stale == 1 && seen.held.len() == 1 && seen.owners.contains(&Some(seen.held[0]))
		})
		.cover_quiet("outlived its stream", |_, seen| {
			seen.orphaned == 1 && seen.held.is_empty()
		})
		.check()
		.unwrap();
}

#[test]
#[cfg_attr(miri, ignore = "replays every history twice")]
fn audited() {
	klaw::history(Model).up_to(5).audit().check().unwrap();
}

/// What a lease holds stays usable after the buffer and its descriptors are gone.
#[test]
fn lease_owns_its_descriptors_and_layout() {
	use std::io::{Read, Write};

	let (reader, mut writer) = std::io::pipe().unwrap();
	let mut chunk = crate::spa::sys::spa_chunk {
		offset: 16,
		size: 32,
		stride: 8,
		flags: 0,
	};
	let mut plane = |type_: DataType, fd: i64| crate::spa::sys::spa_data {
		type_: type_.as_raw(),
		flags: DataFlags::READABLE.bits(),
		fd,
		mapoffset: 4096,
		maxsize: 64,
		data: ptr::null_mut(),
		chunk: &raw mut chunk,
	};
	let raw = std::os::fd::AsRawFd::as_raw_fd(&reader).into();
	// A descriptor means nothing in a plane of plain memory, and is absent from an unset one.
	let planes = [
		plane(DataType::DmaBuf, raw),
		plane(DataType::MemPtr, raw),
		plane(DataType::MemFd, -1),
	];
	// SAFETY: `Data` is transparent over `spa_data`, whose chunk and descriptor are live here.
	let datas = unsafe { std::slice::from_raw_parts(planes.as_ptr().cast::<Data>(), planes.len()) };
	let (pool, returned) = Pool::new().unwrap();
	// SAFETY: a zeroed `pw_buffer` is one without a `spa_buffer`.
	let mut buffer = unsafe { std::mem::zeroed::<pw_buffer>() };
	let lease = pool.lease(NonNull::from(&mut buffer), datas).unwrap();
	assert_eq!(
		datas[0].fd().map(|fd| std::os::fd::AsRawFd::as_raw_fd(&fd).into()),
		Some(raw)
	);

	drop(reader);
	drop((pool, returned));
	let lease = std::thread::spawn(move || lease).join().unwrap();
	let [dma, memory, unset] = lease.planes() else {
		panic!("{lease:?}");
	};
	assert_eq!((dma.type_(), dma.flags()), (DataType::DmaBuf, DataFlags::READABLE));
	assert_eq!((dma.map_offset(), dma.max_size()), (4096, 64));
	let region = dma.chunk().unwrap();
	assert_eq!((region.offset(), region.size(), region.stride()), (16, 32, 8));
	assert!(memory.fd().is_none() && unset.fd().is_none());

	writer.write_all(b"frame").unwrap();
	let mut bytes = [0; 5];
	let mut reader = std::fs::File::from(dma.fd().unwrap().try_clone_to_owned().unwrap());
	reader.read_exact(&mut bytes).unwrap();
	assert_eq!(&bytes, b"frame");
}

#[test]
fn refused_lease_leaves_the_slot_and_ticket_available() {
	let (pool, returned) = Pool::new().unwrap();
	let mock = Mock::new();
	let slot = NonNull::new(mock.slots[0]).unwrap();
	let (failed, result) = crate::fuzz::refuse(0, || pool.lease(slot, &[]));
	assert!(failed && matches!(result, Err(Error::NoMemory)));
	assert_eq!(pool.leased(), 0);
	let lease = pool.lease(slot, &[]).unwrap();
	assert_eq!(lease.ticket.generation, 0);
	assert!(pool.lease(slot, &[]).is_err());
	assert_eq!(pool.leased(), 1);
	drop(lease);
	let ticket = returned.drain().pop_front().unwrap();
	assert_eq!(pool.reclaim(ticket), Some(slot));
	assert_eq!(pool.reclaim(ticket), None);
	assert_eq!(pool.leased(), 0);
}
