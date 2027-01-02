//! Rows of macroblocks worked on by several threads at once, each row a little behind the one
//! above it, which it reads.

#[cfg(not(target_arch = "wasm32"))]
use std::any::Any;
#[cfg(all(test, not(target_arch = "wasm32")))]
use std::ops::ControlFlow;
#[cfg(not(target_arch = "wasm32"))]
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
#[cfg(all(test, not(target_arch = "wasm32")))]
use std::sync::atomic::AtomicUsize;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};

#[cfg(not(target_arch = "wasm32"))]
use crate::syntax::Error;

/// What a macroblock leaves for later ones, once it is done, or `None` once it never will be.
#[cfg(not(target_arch = "wasm32"))]
pub(super) type Cell<T> = OnceLock<Option<T>>;

/// What the macroblock of `cell` left, if it is done.
#[cfg(not(target_arch = "wasm32"))]
fn done<T>(cell: &Cell<T>) -> Option<&T> {
	cell.get()?.as_ref()
}

/// The most threads that can work at once on `width` by `height` macroblocks: each row runs two
/// macroblocks behind the one above.
pub fn most(width: usize, height: usize) -> usize {
	height.min(width.div_ceil(2))
}

/// What a macroblock's neighbours A, B, C, and D (6.4.9) left, where in the picture: one slice
/// holds it all.
#[derive(Debug)]
pub struct Around<'a, T> {
	pub a: Option<&'a T>,
	pub b: Option<&'a T>,
	pub c: Option<&'a T>,
	pub d: Option<&'a T>,
}

/// A row of macroblocks, worked on from the left.
#[cfg(not(target_arch = "wasm32"))]
pub struct Row<'a, T> {
	/// Its index, from the top.
	#[cfg(test)]
	pub y: usize,
	/// The row above's macroblocks, none for the first row.
	above: &'a [Cell<T>],
	cells: &'a [Cell<T>],
	/// The macroblocks done.
	done: usize,
	stop: &'a AtomicBool,
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Row<'_, T> {
	/// The next macroblock's neighbours, once the row above is done with them, or `None` when the
	/// picture stops short of it.
	pub fn around(&self) -> Option<Around<'_, T>> {
		if self.stop.load(Ordering::Relaxed) {
			return None;
		}
		let x = self.done;
		if let Some(last) = self.above.len().checked_sub(1) {
			// A row fills its cells in order, so those before this one are done too.
			self.above[last.min(x + 1)].wait().as_ref()?;
		}
		Some(Around {
			a: x.checked_sub(1).and_then(|x| done(&self.cells[x])),
			b: self.above.get(x).and_then(done),
			c: self.above.get(x + 1).and_then(done),
			d: x.checked_sub(1).and_then(|x| self.above.get(x)).and_then(done),
		})
	}

	/// Finishes the next macroblock, leaving `value` for later ones.
	pub fn push(&mut self, value: T) {
		self.set(Some(value));
	}

	fn set(&mut self, value: Option<T>) {
		assert!(self.cells[self.done].set(value).is_ok(), "a macroblock finishes once");
		self.done += 1;
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Drop for Row<'_, T> {
	/// Releases the row below, if it waits for macroblocks this row stopped short of.
	fn drop(&mut self) {
		while self.done < self.cells.len() {
			self.set(None);
		}
	}
}

/// Reusable wavefront cell grid shared across frame attempts.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Grid<T> {
	cells: Vec<Cell<T>>,
	width: usize,
	height: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Grid<T> {
	/// Allocates a grid for `width` by `height` macroblocks, failing cleanly on OOM.
	pub fn new(width: usize, height: usize) -> Result<Self, Error> {
		let count = width.checked_mul(height).ok_or(Error::Range)?;
		let mut cells = Vec::new();
		cells.try_reserve_exact(count).map_err(|_| Error::OutOfMemory)?;
		cells.resize_with(count, Cell::new);
		Ok(Self { cells, width, height })
	}

	/// Borrows row `y` for a worker, or `None` if `y` is past the picture.
	pub fn row<'a>(&'a self, y: usize, stop: &'a AtomicBool) -> Option<Row<'a, T>> {
		if y >= self.height {
			return None;
		}
		let start = y * self.width;
		let above = y
			.checked_sub(1)
			.map_or(&[][..], |prev| &self.cells[prev * self.width..(prev + 1) * self.width]);
		Some(Row {
			#[cfg(test)]
			y,
			above,
			cells: &self.cells[start..start + self.width],
			done: 0,
			stop,
		})
	}

	/// What each finished macroblock of row `y` left.
	pub fn row_done(&self, y: usize) -> impl Iterator<Item = &T> {
		let start = y * self.width;
		self.cells[start..start + self.width].iter().filter_map(done)
	}

	/// Resets the first `rows` rows in place without reallocating.
	pub fn reset(&mut self, rows: usize) {
		let end = rows.min(self.height) * self.width;
		for cell in &mut self.cells[..end] {
			let _ = cell.take();
		}
	}

	/// Resets every row in place, moving each present cell value into `out`.
	pub fn reset_into(&mut self, rows: usize, out: &mut Vec<T>) {
		let end = rows.min(self.height) * self.width;
		for cell in &mut self.cells[..end] {
			if let Some(Some(value)) = cell.take() {
				out.push(value);
			}
		}
	}
}

/// Decoupled ordered handoff queue with a bounded pool of reusable buffers.
///
/// Workers acquire a buffer before claiming a row, submit their finished row under an O(1) lock,
/// and opportunistically drain consecutive ready rows in strict `0..height` order *outside* the
/// lock without ever blocking waiting for earlier rows.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct OrderedQueue<S, B> {
	state: Mutex<QueueState<S, B>>,
	free_cv: Condvar,
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(test, derive(Clone, Debug, PartialEq, Eq, Hash))]
pub(super) struct QueueState<S, B> {
	slots: Vec<Option<S>>,
	next_y: usize,
	draining: bool,
	stopped: bool,
	free: Vec<B>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<S, B> QueueState<S, B> {
	pub(super) fn new(height: usize, free: Vec<B>) -> Result<Self, Error> {
		let mut slots = Vec::new();
		slots.try_reserve_exact(height).map_err(|_| Error::OutOfMemory)?;
		slots.resize_with(height, || None);
		Ok(Self {
			slots,
			next_y: 0,
			draining: false,
			stopped: false,
			free,
		})
	}

	/// Attempts to borrow a buffer: `Ok(Some(buf))` acquired, `Ok(None)` must wait, `Err(())` stopped.
	pub(super) fn try_acquire(&mut self, stopped_global: bool) -> Result<Option<B>, ()> {
		if self.stopped || stopped_global {
			return Err(());
		}
		Ok(self.free.pop())
	}

	pub(super) fn release(&mut self, buf: B) {
		self.free.push(buf);
	}

	pub(super) fn submit(&mut self, y: usize, slot: S) {
		self.slots[y] = Some(slot);
	}

	/// Claims the exclusive drain token and pops `next_y` if ready and no one else is draining.
	pub(super) fn start_drain(&mut self, stopped_global: bool) -> Option<(usize, S)> {
		if self.draining || self.stopped || stopped_global {
			return None;
		}
		let next_y = self.next_y;
		let first = self.slots.get_mut(next_y).and_then(Option::take)?;
		self.draining = true;
		Some((next_y, first))
	}

	/// Completes draining `cur_y` and either returns the next ready row or releases the drain token.
	/// Returns `(next_item, wake_all, wake_one)`.
	pub(super) fn finish_drain_step(
		&mut self,
		cur_y: usize,
		recycled: Option<B>,
		keep_going: bool,
		stopped_global: bool,
	) -> (Option<(usize, S)>, bool, bool) {
		let wake_one = if let Some(buf) = recycled {
			self.free.push(buf);
			true
		} else {
			false
		};
		self.next_y = cur_y + 1;
		if !keep_going || self.stopped || stopped_global {
			self.stopped = true;
			self.draining = false;
			return (None, true, wake_one);
		}
		if let Some(next) = self.slots.get_mut(self.next_y).and_then(Option::take) {
			return (Some((self.next_y, next)), false, wake_one);
		}
		self.draining = false;
		(None, false, wake_one)
	}

	pub(super) fn panic_drain(&mut self) {
		self.draining = false;
		self.stopped = true;
	}

	pub(super) fn abort(&mut self) {
		self.stopped = true;
	}

	pub(super) fn reclaim(mut self, mut extract: impl FnMut(S) -> Option<B>) -> (usize, Vec<B>) {
		for slot in self.slots.drain(..).flatten() {
			if let Some(buf) = extract(slot) {
				self.free.push(buf);
			}
		}
		(self.next_y, self.free)
	}

	#[cfg(test)]
	pub(super) fn is_draining(&self) -> bool {
		self.draining
	}

	#[cfg(test)]
	pub(super) fn is_stopped(&self) -> bool {
		self.stopped
	}

	#[cfg(test)]
	pub(super) fn next_y(&self) -> usize {
		self.next_y
	}

	#[cfg(test)]
	pub(super) fn free_len(&self) -> usize {
		self.free.len()
	}

	#[cfg(test)]
	pub(super) fn queued_count(&self) -> usize {
		self.slots.iter().filter(|s| s.is_some()).count()
	}
}

#[cfg(not(target_arch = "wasm32"))]
struct DrainGuard<'a, S, B> {
	queue: &'a OrderedQueue<S, B>,
	stop: &'a AtomicBool,
	active: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl<S, B> Drop for DrainGuard<'_, S, B> {
	fn drop(&mut self) {
		if self.active {
			self.stop.store(true, Ordering::Release);
			let mut state = self.queue.state.lock().unwrap_or_else(PoisonError::into_inner);
			state.panic_drain();
			self.queue.free_cv.notify_all();
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl<S, B> OrderedQueue<S, B> {
	/// Builds an ordered queue for `height` rows backed by `free` reusable buffers.
	pub fn new(height: usize, free: Vec<B>) -> Result<Self, Error> {
		Ok(Self {
			state: Mutex::new(QueueState::new(height, free)?),
			free_cv: Condvar::new(),
		})
	}

	/// Loads reusable buffers into a freshly allocated queue before dispatching workers.
	pub fn load_free(&mut self, free: Vec<B>) {
		self.state.get_mut().unwrap_or_else(PoisonError::into_inner).free = free;
	}

	/// Borrows a reusable buffer, waiting only if every buffer is currently held by active workers
	/// or queued rows. Returns `None` once stopped.
	pub fn acquire(&self, stop: &AtomicBool) -> Option<B> {
		let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
		loop {
			match state.try_acquire(stop.load(Ordering::Acquire)) {
				Ok(Some(buf)) => return Some(buf),
				Ok(None) => {
					state = self.free_cv.wait(state).unwrap_or_else(PoisonError::into_inner);
				}
				Err(()) => return None,
			}
		}
	}

	/// Returns an unused buffer to the free list.
	pub fn release(&self, buf: B) {
		let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
		state.release(buf);
		self.free_cv.notify_one();
	}

	/// Records row `y`'s result without immediately draining. The caller must subsequently call
	/// [`try_drain`](Self::try_drain) unless the job has stopped.
	pub fn submit(&self, y: usize, slot: S) {
		let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
		state.submit(y, slot);
	}

	/// If no other thread is draining and `next_y` is ready, drains all consecutive ready rows in
	/// order *outside* the queue lock.
	pub fn try_drain(&self, stop: &AtomicBool, drain: impl FnMut(usize, S) -> (Option<B>, bool)) {
		let Some((cur_y, cur)) = ({
			let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
			state.start_drain(stop.load(Ordering::Acquire))
		}) else {
			return;
		};
		self.drain_loop(cur_y, cur, stop, drain);
	}

	/// Submits row `y`'s result and, if no other thread is draining and `next_y` is ready,
	/// drains all consecutive ready rows in order *outside* the queue lock.
	///
	/// `drain` receives `(y, slot)` and returns `(recycled_buffer, keep_going)`. Returning
	/// `keep_going = false` stops this queue; if the caller wants to stop the whole frame it
	/// should also call `abort` on all queues.
	pub fn submit_and_drain(
		&self,
		y: usize,
		slot: S,
		stop: &AtomicBool,
		drain: impl FnMut(usize, S) -> (Option<B>, bool),
	) {
		let Some((cur_y, cur)) = ({
			let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
			state.submit(y, slot);
			state.start_drain(stop.load(Ordering::Acquire))
		}) else {
			return;
		};
		self.drain_loop(cur_y, cur, stop, drain);
	}

	fn drain_loop(
		&self,
		mut cur_y: usize,
		mut cur: S,
		stop: &AtomicBool,
		mut drain: impl FnMut(usize, S) -> (Option<B>, bool),
	) {
		let mut guard = DrainGuard {
			queue: self,
			stop,
			active: true,
		};
		loop {
			let (recycled, keep_going) = drain(cur_y, cur);
			let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
			let (next, wake_all, wake_one) =
				state.finish_drain_step(cur_y, recycled, keep_going, stop.load(Ordering::Acquire));
			if wake_all {
				self.free_cv.notify_all();
			} else if wake_one {
				self.free_cv.notify_one();
			}
			match next {
				Some((ny, item)) => {
					cur_y = ny;
					cur = item;
				}
				None => {
					guard.active = false;
					return;
				}
			}
		}
	}

	/// Stops the queue and wakes every thread waiting in [`acquire`](Self::acquire).
	pub fn abort(&self, stop: &AtomicBool) {
		stop.store(true, Ordering::Release);
		let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
		state.abort();
		self.free_cv.notify_all();
	}

	/// Reclaims every reusable buffer (from both `free` and any undrained slots) and returns
	/// `(next_y, buffers)` once no worker holds a reference to the queue.
	pub fn reclaim(self, extract: impl FnMut(S) -> Option<B>) -> (usize, Vec<B>) {
		let state = self.state.into_inner().unwrap_or_else(PoisonError::into_inner);
		state.reclaim(extract)
	}
}

/// Work submitted to a persistent [`Pool`].
#[cfg(not(target_arch = "wasm32"))]
pub(super) trait Task<W>: Send + Sync {
	/// Runs on the caller thread and on every pool worker thread.
	fn run(&self, worker: &mut W);
	/// Unblocks every thread waiting inside [`run`](Self::run) when another thread panics.
	fn abort(&self);
}

#[cfg(not(target_arch = "wasm32"))]
struct PoolState<W> {
	generation: u64,
	task: Option<Arc<dyn Task<W>>>,
	active: usize,
	shutdown: bool,
	panic: Option<Box<dyn Any + Send>>,
}

#[cfg(not(target_arch = "wasm32"))]
struct PoolShared<W> {
	state: Mutex<PoolState<W>>,
	work_cv: Condvar,
	done_cv: Condvar,
	#[cfg(test)]
	live: Arc<AtomicUsize>,
}

/// Ensures a worker always drops its `Arc<Task>` before decrementing `active` and notifying
/// `done_cv`, even on double panic.
#[cfg(not(target_arch = "wasm32"))]
struct WorkerExitGuard<'a, W> {
	shared: &'a PoolShared<W>,
	task: Option<Arc<dyn Task<W>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<W> Drop for WorkerExitGuard<'_, W> {
	fn drop(&mut self) {
		// Drop our Arc clone before signaling completion so the caller regains sole ownership.
		drop(self.task.take());
		let mut state = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
		state.active = state.active.saturating_sub(1);
		if state.active == 0 {
			self.shared.done_cv.notify_one();
		}
	}
}

/// Ensures the caller always aborts and waits for all workers to drop their `Arc<Task>`
/// before unwinding or returning.
#[cfg(not(target_arch = "wasm32"))]
struct RunGuard<'a, W, T: Task<W>> {
	shared: &'a PoolShared<W>,
	task: &'a T,
	finished: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl<W, T: Task<W>> Drop for RunGuard<'_, W, T> {
	fn drop(&mut self) {
		if !self.finished {
			self.task.abort();
			let mut state = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
			state = self
				.shared
				.done_cv
				.wait_while(state, |s| s.active > 0)
				.unwrap_or_else(PoisonError::into_inner);
			state.task = None;
		}
	}
}

/// Persistent worker pool owning `N` background OS threads (for `N + 1` total threads including the
/// caller). Cleanly joins every thread on [`Drop`].
///
/// Wrapped in [`AssertUnwindSafe`] so [`Encoder`](super::Encoder) preserves its `UnwindSafe` and
/// `RefUnwindSafe` auto-traits: every job aborts and joins all workers before unwinding, and
/// [`Drop`] joins every thread cleanly even during stack unwinding.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Pool<W: Send + 'static> {
	shared: AssertUnwindSafe<Arc<PoolShared<W>>>,
	handles: AssertUnwindSafe<Vec<std::thread::JoinHandle<()>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<W: Send + 'static> Pool<W> {
	/// Starts up to `workers` persistent background threads. Allocation failure returns
	/// [`Error::OutOfMemory`] before any thread is started; if the system refuses to start a
	/// thread, the pool stops trying and runs with the workers that did start (down to none).
	#[cfg(test)]
	pub fn new(workers: usize, make_worker: impl FnMut() -> W) -> Result<Self, Error> {
		Self::new_with_spawner(workers, make_worker, |f| {
			std::thread::Builder::new().name("kodecs-h264".into()).spawn(f)
		})
	}

	/// Like [`new`](Self::new), with an injectable thread spawner for deterministic failure tests.
	pub(super) fn new_with_spawner(
		workers: usize,
		mut make_worker: impl FnMut() -> W,
		mut spawn: impl FnMut(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
	) -> Result<Self, Error> {
		let shared = Arc::new(PoolShared {
			state: Mutex::new(PoolState {
				generation: 0,
				task: None,
				active: 0,
				shutdown: false,
				panic: None,
			}),
			work_cv: Condvar::new(),
			done_cv: Condvar::new(),
			#[cfg(test)]
			live: Arc::new(AtomicUsize::new(0)),
		});
		let mut handles = Vec::new();
		handles.try_reserve_exact(workers).map_err(|_| Error::OutOfMemory)?;
		// Allocate each worker's local state fallibly before spawning any OS thread, so large
		// worker states (e.g. `Mb`) never live inside `Box::new`'s infallible closure allocation.
		let mut locals = Vec::new();
		locals.try_reserve_exact(workers).map_err(|_| Error::OutOfMemory)?;
		for _ in 0..workers {
			let mut slot = Vec::new();
			slot.try_reserve_exact(1).map_err(|_| Error::OutOfMemory)?;
			slot.push(make_worker());
			locals.push(slot);
		}
		for mut local_slot in locals {
			let shared_worker = Arc::clone(&shared);
			#[cfg(test)]
			shared.live.fetch_add(1, Ordering::AcqRel);
			let body: Box<dyn FnOnce() + Send> = Box::new(move || {
				let local = &mut local_slot[0];
				#[cfg(test)]
				struct LiveGuard(Arc<AtomicUsize>);
				#[cfg(test)]
				impl Drop for LiveGuard {
					fn drop(&mut self) {
						self.0.fetch_sub(1, Ordering::AcqRel);
					}
				}
				#[cfg(test)]
				let _live_guard = LiveGuard(Arc::clone(&shared_worker.live));
				let mut seen = 0u64;
				loop {
					let task = {
						let mut state = shared_worker.state.lock().unwrap_or_else(PoisonError::into_inner);
						state = shared_worker
							.work_cv
							.wait_while(state, |s| !s.shutdown && s.generation == seen)
							.unwrap_or_else(PoisonError::into_inner);
						if state.shutdown {
							return;
						}
						seen = state.generation;
						Arc::clone(state.task.as_ref().expect("active task"))
					};
					let exit_guard = WorkerExitGuard {
						shared: &shared_worker,
						task: Some(task),
					};
					let task = exit_guard.task.as_ref().expect("active task");
					let outcome = catch_unwind(AssertUnwindSafe(|| {
						task.run(local);
					}));
					if let Err(payload) = outcome {
						task.abort();
						let mut state = shared_worker.state.lock().unwrap_or_else(PoisonError::into_inner);
						if state.panic.is_none() {
							state.panic = Some(payload);
						}
					}
					drop(exit_guard);
				}
			});
			match spawn(body) {
				Ok(handle) => handles.push(handle),
				Err(_) => {
					#[cfg(test)]
					shared.live.fetch_sub(1, Ordering::AcqRel);
					// A thread the system refuses to start leaves its rows to the workers that
					// did start (down to the caller alone).
					break;
				}
			}
		}
		Ok(Self {
			shared: AssertUnwindSafe(shared),
			handles: AssertUnwindSafe(handles),
		})
	}

	/// Counter of live background worker threads owned by this pool, for drop/join verification.
	#[cfg(test)]
	pub fn live_workers(&self) -> Arc<AtomicUsize> {
		Arc::clone(&self.shared.0.live)
	}

	/// Runs `task` across all background threads plus the caller thread, returning `task` once
	/// every worker has dropped its `Arc` clone. Re-throws any worker panic after all workers stop.
	pub fn execute<T: Task<W> + 'static>(&self, caller: &mut W, task: Arc<T>) -> Arc<T> {
		if self.handles.0.is_empty() {
			task.run(caller);
			return task;
		}
		let worker_count = self.handles.0.len();
		{
			let mut state = self.shared.0.state.lock().unwrap_or_else(PoisonError::into_inner);
			debug_assert_eq!(state.active, 0);
			state.panic = None;
			state.task = Some(Arc::clone(&task) as Arc<dyn Task<W>>);
			state.active = worker_count;
			state.generation = state.generation.wrapping_add(1);
			self.shared.0.work_cv.notify_all();
		}
		let mut guard = RunGuard {
			shared: &self.shared.0,
			task: &*task,
			finished: false,
		};
		task.run(caller);
		let panic = {
			let mut state = self.shared.0.state.lock().unwrap_or_else(PoisonError::into_inner);
			state = self
				.shared
				.0
				.done_cv
				.wait_while(state, |s| s.active > 0)
				.unwrap_or_else(PoisonError::into_inner);
			state.task = None;
			state.panic.take()
		};
		guard.finished = true;
		drop(guard);
		if let Some(payload) = panic {
			resume_unwind(payload);
		}
		task
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl<W: Send + 'static> Drop for Pool<W> {
	fn drop(&mut self) {
		{
			let mut state = self.shared.0.state.lock().unwrap_or_else(PoisonError::into_inner);
			state.shutdown = true;
			state.task = None;
			self.shared.0.work_cv.notify_all();
		}
		for handle in self.handles.0.drain(..) {
			let _ = handle.join();
		}
	}
}

/// Test-only helper matching the legacy wavefront `run` contract on top of [`Pool`], [`Grid`], and
/// [`OrderedQueue`].
#[cfg(all(test, not(target_arch = "wasm32")))]
pub fn run<W: Send + 'static, T: Send + Sync + 'static, R: Send + 'static, B: Send + 'static>(
	workers: Vec<W>,
	width: usize,
	height: usize,
	work: impl Fn(&mut W, &mut Row<'_, T>) -> Option<R> + Send + Sync + 'static,
	join: impl FnMut(&Grid<T>, usize, R) -> ControlFlow<B> + Send + 'static,
) -> ControlFlow<B> {
	struct TestTask<W, T, R, B, F, J> {
		grid: Grid<T>,
		queue: OrderedQueue<R, ()>,
		claimed: AtomicUsize,
		stop: AtomicBool,
		work: F,
		join: Mutex<(J, Option<B>)>,
		_worker: std::marker::PhantomData<fn(&mut W)>,
	}

	impl<W, T, R, B, F, J> Task<W> for TestTask<W, T, R, B, F, J>
	where
		W: Send + 'static,
		T: Send + Sync + 'static,
		R: Send + 'static,
		B: Send + 'static,
		F: Fn(&mut W, &mut Row<'_, T>) -> Option<R> + Send + Sync + 'static,
		J: FnMut(&Grid<T>, usize, R) -> ControlFlow<B> + Send + 'static,
	{
		fn run(&self, worker: &mut W) {
			loop {
				if self.stop.load(Ordering::Acquire) {
					return;
				}
				let y = self.claimed.fetch_add(1, Ordering::Relaxed);
				let Some(mut row) = self.grid.row(y, &self.stop) else {
					return;
				};
				let Some(result) = (self.work)(worker, &mut row) else {
					return;
				};
				drop(row);
				self.queue.submit_and_drain(y, result, &self.stop, |dy, item| {
					let mut state = self.join.lock().unwrap_or_else(PoisonError::into_inner);
					match (state.0)(&self.grid, dy, item) {
						ControlFlow::Continue(()) => (None, true),
						ControlFlow::Break(broke) => {
							state.1 = Some(broke);
							self.stop.store(true, Ordering::Release);
							(None, false)
						}
					}
				});
			}
		}

		fn abort(&self) {
			self.queue.abort(&self.stop);
		}
	}

	let mut iter = workers.into_iter();
	let mut first = iter.next().expect("a worker");
	let rest: Vec<W> = iter.collect();
	let mut rest_iter = rest.into_iter();
	let pool = Pool::new(rest_iter.len(), || rest_iter.next().unwrap()).expect("pool");
	let task = Arc::new(TestTask {
		grid: Grid::new(width, height).expect("grid"),
		queue: OrderedQueue::new(height, Vec::new()).expect("queue"),
		claimed: AtomicUsize::new(0),
		stop: AtomicBool::new(false),
		work,
		join: Mutex::new((join, None)),
		_worker: std::marker::PhantomData,
	});
	let task = pool.execute(&mut first, task);
	let task = Arc::try_unwrap(task).ok().expect("sole owner");
	let (next_y, _) = task.queue.reclaim(|_| None);
	let (_, broke) = task.join.into_inner().expect("join");
	match broke {
		Some(broke) => ControlFlow::Break(broke),
		None => {
			assert_eq!(next_y, height, "a row stopped short without breaking");
			ControlFlow::Continue(())
		}
	}
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod model;
#[cfg(test)]
mod test;
