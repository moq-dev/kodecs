#[cfg(not(target_arch = "wasm32"))]
use std::convert::Infallible;
#[cfg(not(target_arch = "wasm32"))]
use std::panic::{AssertUnwindSafe, catch_unwind};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex, mpsc};

#[cfg(not(target_arch = "wasm32"))]
use super::*;

/// What macroblock (`x`, `y`) leaves in these tests.
#[cfg(not(target_arch = "wasm32"))]
fn value(x: usize, y: usize) -> usize {
	1000 * y + x
}

/// Every macroblock sees the neighbours the picture holds, and the rows join from the top, on any
/// number of threads over any size.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn neighbours_and_order() {
	for (width, height) in [(1, 1), (1, 9), (2, 5), (3, 3), (9, 1), (8, 20), (40, 30)] {
		for threads in [1, 2, 3, 8, 50] {
			let joined = Arc::new(Mutex::new(Vec::new()));
			let joined_ref = Arc::clone(&joined);
			let flow = run(
				vec![(); threads],
				width,
				height,
				move |(), row| {
					let y = row.y;
					for x in 0..width {
						let around = row.around()?;
						let up = y.checked_sub(1);
						let want = [
							x.checked_sub(1).map(|x| value(x, y)),
							up.map(|y| value(x, y)),
							up.filter(|_| x + 1 < width).map(|y| value(x + 1, y)),
							up.zip(x.checked_sub(1)).map(|(y, x)| value(x, y)),
						];
						assert_eq!([around.a, around.b, around.c, around.d].map(Option::<&_>::copied), want);
						row.push(value(x, y));
					}
					Some(2 * y)
				},
				move |grid, y, result| {
					assert_eq!(result, 2 * y);
					assert!(grid.row_done(y).copied().eq((0..width).map(|x| value(x, y))));
					joined_ref.lock().unwrap().push(y);
					ControlFlow::<Infallible>::Continue(())
				},
			);
			assert_eq!(flow, ControlFlow::Continue(()));
			assert!(
				joined.lock().unwrap().iter().copied().eq(0..height),
				"{width}x{height} on {threads}"
			);
		}
	}
}

/// A row starts before the one above it ends: the first here waits for the second midway.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rows_overlap() {
	let (started, waiting) = mpsc::channel();
	let waiting = Mutex::new(waiting);
	let flow = run(
		vec![(); 2],
		16,
		2,
		move |(), row| {
			for x in 0..16 {
				row.around()?;
				match (row.y, x) {
					(0, 8) => waiting.lock().unwrap().recv().unwrap(),
					(1, 0) => started.send(()).unwrap(),
					_ => {}
				}
				row.push(());
			}
			Some(())
		},
		|_, _, ()| ControlFlow::<Infallible>::Continue(()),
	);
	assert_eq!(flow, ControlFlow::Continue(()));
}

/// The first row to break is the one returned, whether it finished or stopped short, and no row
/// after it joins.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn breaks_in_order() {
	let (width, height) = (12, 20);
	for threads in [1, 2, 8] {
		for at in [0, 1, 7, height - 1] {
			for short in [false, true] {
				let joined = Arc::new(Mutex::new(0usize));
				let joined_ref = Arc::clone(&joined);
				let flow = run(
					vec![(); threads],
					width,
					height,
					move |(), row| {
						for x in 0..width {
							row.around()?;
							if short && row.y >= at && x == 5 {
								return Some(true);
							}
							row.push(());
						}
						Some(row.y >= at)
					},
					move |_, y, stop| {
						*joined_ref.lock().unwrap() += 1;
						if stop {
							ControlFlow::Break(y)
						} else {
							ControlFlow::Continue(())
						}
					},
				);
				assert_eq!(flow, ControlFlow::Break(at), "on {threads}");
				assert_eq!(*joined.lock().unwrap(), at + 1);
			}
		}
	}
}

/// A panic in either closure reaches the caller instead of leaving the other threads waiting, at
/// the row's start, midway, and with all of it pushed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn panics_pass_on() {
	let (width, height) = (12, 20);
	for threads in [1, 2, 8] {
		for at in [0, 5, width, width + 1] {
			let result = catch_unwind(AssertUnwindSafe(|| {
				run(
					vec![(); threads],
					width,
					height,
					move |(), row| {
						for x in 0..width {
							row.around()?;
							assert!((row.y, x) != (3, at), "in a row");
							row.push(());
						}
						assert!((row.y, width) != (3, at), "after a row");
						Some(())
					},
					move |_, y, ()| {
						assert!((y, width + 1) != (3, at), "joining a row");
						ControlFlow::<Infallible>::Continue(())
					},
				)
			}));
			assert!(result.is_err(), "on {threads}, at {at}");
		}
	}
}

/// A worker panic aborts waiters, propagates to the caller, leaves the pool usable after the panic
/// is caught, and dropping the pool joins every thread cleanly.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pool_worker_panic_does_not_hang_or_leak() {
	struct PanicWorkerTask {
		stop: AtomicBool,
		queue: OrderedQueue<usize, usize>,
		claimed: AtomicUsize,
		panic_on_worker: bool,
	}

	impl Task<usize> for PanicWorkerTask {
		fn run(&self, id: &mut usize) {
			let slot = self.claimed.fetch_add(1, Ordering::Relaxed);
			if self.panic_on_worker && *id == 1 {
				panic!("simulated worker panic");
			}
			// Wait in acquire until aborted by the panicking worker (buffers = 0 on panic run).
			if let Some(buf) = self.queue.acquire(&self.stop) {
				self.queue
					.submit_and_drain(slot, buf, &self.stop, |_, b| (Some(b), true));
			}
		}

		fn abort(&self) {
			self.queue.abort(&self.stop);
		}
	}

	let mut next_id = 1usize;
	let pool = Pool::new(3, || {
		let id = next_id;
		next_id += 1;
		id
	})
	.unwrap();
	let live = pool.live_workers();
	assert_eq!(live.load(Ordering::Acquire), 3);

	let mut caller = 0usize;
	let panicked = catch_unwind(AssertUnwindSafe(|| {
		let task = Arc::new(PanicWorkerTask {
			stop: AtomicBool::new(false),
			queue: OrderedQueue::new(4, Vec::new()).unwrap(),
			claimed: AtomicUsize::new(0),
			panic_on_worker: true,
		});
		let _ = pool.execute(&mut caller, task);
	}));
	assert!(panicked.is_err());
	assert_eq!(live.load(Ordering::Acquire), 3, "workers survive a caught panic");

	// The pool still runs a clean job after a caught panic.
	let task = Arc::new(PanicWorkerTask {
		stop: AtomicBool::new(false),
		queue: OrderedQueue::new(4, vec![0, 1, 2, 3]).unwrap(),
		claimed: AtomicUsize::new(0),
		panic_on_worker: false,
	});
	let task = pool.execute(&mut caller, task);
	let task = Arc::try_unwrap(task).ok().expect("sole owner");
	let (next_y, free) = task.queue.reclaim(Some);
	assert_eq!((next_y, free.len()), (4, 4));

	drop(pool);
	assert_eq!(live.load(Ordering::Acquire), 0, "dropping pool joins every thread");
}

/// A panic on the caller thread aborts blocked workers via `RunGuard`, waits for every worker to
/// release the task before unwinding, and leaves the pool cleanly joinable on drop.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pool_caller_panic_does_not_hang_or_leak() {
	struct CallerPanicTask {
		stop: AtomicBool,
		grid: Grid<usize>,
		claimed: AtomicUsize,
	}

	impl Task<bool> for CallerPanicTask {
		fn run(&self, is_caller: &mut bool) {
			if *is_caller {
				panic!("simulated caller panic");
			}
			let y = self.claimed.fetch_add(1, Ordering::Relaxed) + 1;
			if let Some(row) = self.grid.row(y, &self.stop) {
				// Row 0 is never filled; workers must be released by RunGuard::drop -> abort().
				while row.around().is_some() {
					std::thread::yield_now();
				}
			}
		}

		fn abort(&self) {
			self.stop.store(true, Ordering::Release);
			// Release row 0 so any worker already parked inside OnceLock::wait unblocks immediately.
			drop(self.grid.row(0, &self.stop));
		}
	}

	let pool = Pool::new(3, || false).unwrap();
	let live = pool.live_workers();
	let mut caller = true;
	let panicked = catch_unwind(AssertUnwindSafe(|| {
		let task = Arc::new(CallerPanicTask {
			stop: AtomicBool::new(false),
			grid: Grid::new(8, 8).unwrap(),
			claimed: AtomicUsize::new(0),
		});
		let _ = pool.execute(&mut caller, task);
	}));
	assert!(panicked.is_err());
	drop(pool);
	assert_eq!(live.load(Ordering::Acquire), 0);
}

/// A panic inside an `OrderedQueue` drain callback releases the drain lock, wakes waiting workers,
/// propagates the panic, and allows the pool to join every thread on drop.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pool_drain_panic_does_not_hang_or_leak() {
	struct DrainPanicTask {
		stop: AtomicBool,
		queue: OrderedQueue<usize, usize>,
		claimed: AtomicUsize,
	}

	impl Task<()> for DrainPanicTask {
		fn run(&self, (): &mut ()) {
			loop {
				let Some(buf) = self.queue.acquire(&self.stop) else {
					return;
				};
				let y = self.claimed.fetch_add(1, Ordering::Relaxed);
				if y >= 6 {
					self.queue.release(buf);
					return;
				}
				self.queue.submit_and_drain(y, buf, &self.stop, |dy, b| {
					assert_ne!(dy, 1, "simulated drain panic");
					(Some(b), true)
				});
			}
		}

		fn abort(&self) {
			self.queue.abort(&self.stop);
		}
	}

	let pool = Pool::new(3, || ()).unwrap();
	let live = pool.live_workers();
	let mut caller = ();
	let panicked = catch_unwind(AssertUnwindSafe(|| {
		let task = Arc::new(DrainPanicTask {
			stop: AtomicBool::new(false),
			queue: OrderedQueue::new(6, vec![0, 1, 2, 3]).unwrap(),
			claimed: AtomicUsize::new(0),
		});
		let _ = pool.execute(&mut caller, task);
	}));
	assert!(panicked.is_err());
	drop(pool);
	assert_eq!(live.load(Ordering::Acquire), 0);
}

/// If spawning worker `fail_at` (first, middle, or last) fails, the pool stops trying to start
/// more workers, runs tasks cleanly with the threads that did start (down to the caller alone),
/// and joins every started thread on drop.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pool_spawn_failure_keeps_started_threads_and_joins_on_drop() {
	struct RowSumTask {
		next: AtomicUsize,
		sum: AtomicUsize,
		rows: usize,
	}
	impl Task<()> for RowSumTask {
		fn run(&self, (): &mut ()) {
			loop {
				let y = self.next.fetch_add(1, Ordering::Relaxed);
				if y >= self.rows {
					return;
				}
				self.sum.fetch_add(y + 1, Ordering::Relaxed);
			}
		}
		fn abort(&self) {}
	}

	// 3 background workers: fail_at = 0 (first), 1 (middle), 2 (last).
	for fail_at in [0usize, 1, 2] {
		let attempts = Arc::new(AtomicUsize::new(0));
		let live = Arc::new(AtomicUsize::new(0));
		let attempts_ref = Arc::clone(&attempts);
		let live_ref = Arc::clone(&live);
		let pool = Pool::new_with_spawner(
			3,
			|| (),
			move |body| {
				let idx = attempts_ref.fetch_add(1, Ordering::AcqRel);
				if idx == fail_at {
					return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "spawn failed"));
				}
				let live_thread = Arc::clone(&live_ref);
				live_thread.fetch_add(1, Ordering::AcqRel);
				std::thread::Builder::new().spawn(move || {
					struct Guard(Arc<AtomicUsize>);
					impl Drop for Guard {
						fn drop(&mut self) {
							self.0.fetch_sub(1, Ordering::AcqRel);
						}
					}
					let _g = Guard(live_thread);
					body();
				})
			},
		)
		.expect("thread spawn failure must keep started workers instead of failing");

		assert_eq!(
			attempts.load(Ordering::Acquire),
			fail_at + 1,
			"must stop trying to spawn after failure {fail_at}"
		);
		let pool_live = pool.live_workers();
		assert_eq!(pool_live.load(Ordering::Acquire), fail_at);
		assert_eq!(live.load(Ordering::Acquire), fail_at);

		let mut caller = ();
		let task = Arc::new(RowSumTask {
			next: AtomicUsize::new(0),
			sum: AtomicUsize::new(0),
			rows: 16,
		});
		let task = pool.execute(&mut caller, task);
		assert_eq!(task.sum.load(Ordering::Acquire), 16 * 17 / 2);

		drop(pool);
		assert_eq!(pool_live.load(Ordering::Acquire), 0);
		assert_eq!(
			live.load(Ordering::Acquire),
			0,
			"every started thread must be joined on drop for fail_at={fail_at}"
		);
	}
}

/// Repeatedly creating and dropping pools leaves zero live threads behind.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pool_drop_joins_every_thread() {
	struct CounterTask(AtomicUsize);
	impl Task<()> for CounterTask {
		fn run(&self, (): &mut ()) {
			self.0.fetch_add(1, Ordering::Relaxed);
		}
		fn abort(&self) {}
	}
	for i in 0..24 {
		let workers = 1 + (i % 4);
		let pool = Pool::new(workers, || ()).unwrap();
		let live = pool.live_workers();
		assert_eq!(live.load(Ordering::Acquire), workers);
		if i % 2 == 0 {
			let mut caller = ();
			let task = pool.execute(&mut caller, Arc::new(CounterTask(AtomicUsize::new(0))));
			assert_eq!(task.0.load(Ordering::Relaxed), workers + 1);
		}
		drop(pool);
		assert_eq!(live.load(Ordering::Acquire), 0);
	}
}
