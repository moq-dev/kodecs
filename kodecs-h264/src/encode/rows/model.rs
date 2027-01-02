//! Exhaustive `klaw::Machine` model checking of the decoupled dual-queue (`cabac` + `deblock`)
//! ordered handoff state machine in [`QueueState`].
//!
//! Explores every reachable state (with no depth cutoff) across worker interleavings — including
//! tight buffer budgets (`buffers == workers`), out-of-order row completion, `Stop::Over` /
//! `Stop::Overflow` early breaks, mid-row errors, and panics — verifying strict drain order,
//! buffer conservation, single-drainer mutual exclusion, and deadlock freedom.

use klaw::{Disabled, Machine, Step};

use super::QueueState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CabacItem {
	Ok(u8),
	Err(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DeblockItem {
	Ready(u8),
	Failed(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WorkerPhase {
	Idle,
	HasCabac(u8),
	HasBoth(u8, u8),
	Working { y: usize, row_buf: u8, plane_buf: u8 },
	TryCabac,
	DrainingCabac { y: usize, item: CabacItem },
	TryDeblock,
	DrainingDeblock { y: usize, item: DeblockItem },
	Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
	AcquireCabac,
	AcquireDeblock,
	ClaimRow,
	FinishOk,
	FinishErr,
	FinishStopped,
	StartCabacDrain,
	StepCabacOk,
	StepCabacBreak,
	PanicCabac,
	StartDeblockDrain,
	StepDeblock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Event {
	worker: usize,
	action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DualQueueMachine {
	height: usize,
	buffers: usize,
	/// Row index that triggers a `Stop::Over`/`Stop::Overflow` break in CABAC drain, if any.
	break_at: Option<usize>,
	/// Row index that fails mid-row (like OOM during MB coding), if any.
	fail_at: Option<usize>,
	/// Whether a worker may panic while draining CABAC.
	allow_panic: bool,
	cabac: QueueState<CabacItem, u8>,
	deblock: QueueState<DeblockItem, u8>,
	workers: Vec<WorkerPhase>,
	claimed: usize,
	stop: bool,
	panicked: bool,
	cabac_drained: Vec<usize>,
	deblock_drained: Vec<usize>,
	broke_at: Option<usize>,
	/// Lowest row index that stopped short (failed mid-row), so rows below see `around() == None`.
	short_row: Option<usize>,
}

impl DualQueueMachine {
	fn new(
		workers: usize,
		height: usize,
		buffers: usize,
		break_at: Option<usize>,
		fail_at: Option<usize>,
		allow_panic: bool,
	) -> Self {
		// Use identical buffer tokens so buffer recycling permutations merge cleanly into the
		// same equivalence class while buffer count conservation is checked exactly.
		let free_c = vec![0u8; buffers];
		let free_d = vec![0u8; buffers];
		Self {
			height,
			buffers,
			break_at,
			fail_at,
			allow_panic,
			cabac: QueueState::new(height, free_c).unwrap(),
			deblock: QueueState::new(height, free_d).unwrap(),
			workers: vec![WorkerPhase::Idle; workers],
			claimed: 0,
			stop: false,
			panicked: false,
			cabac_drained: Vec::new(),
			deblock_drained: Vec::new(),
			broke_at: None,
			short_row: None,
		}
	}

	fn abort_all(&mut self) {
		self.stop = true;
		self.cabac.abort();
		self.deblock.abort();
	}

	fn count_buffers(&self) -> (usize, usize) {
		let mut cabac = self.cabac.free_len() + self.cabac.queued_count();
		let mut deblock = self.deblock.free_len() + self.deblock.queued_count();
		for &phase in &self.workers {
			match phase {
				WorkerPhase::HasCabac(_) => cabac += 1,
				WorkerPhase::HasBoth(_, _) | WorkerPhase::Working { .. } => {
					cabac += 1;
					deblock += 1;
				}
				WorkerPhase::DrainingCabac { .. } => cabac += 1,
				WorkerPhase::DrainingDeblock { .. } => deblock += 1,
				WorkerPhase::Idle | WorkerPhase::TryCabac | WorkerPhase::TryDeblock | WorkerPhase::Done => {}
			}
		}
		(cabac, deblock)
	}
}

impl Machine for DualQueueMachine {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		for (w, &phase) in self.workers.iter().enumerate() {
			match phase {
				WorkerPhase::Idle => {
					if self.stop || self.cabac.is_stopped() || self.cabac.free_len() > 0 {
						out.push(Event {
							worker: w,
							action: Action::AcquireCabac,
						});
					}
				}
				WorkerPhase::HasCabac(_) => {
					if self.stop || self.deblock.is_stopped() || self.deblock.free_len() > 0 {
						out.push(Event {
							worker: w,
							action: Action::AcquireDeblock,
						});
					}
				}
				WorkerPhase::HasBoth(_, _) => {
					out.push(Event {
						worker: w,
						action: Action::ClaimRow,
					});
				}
				WorkerPhase::Working { y, .. } => {
					if self.stop || self.short_row.is_some_and(|short| y > short) {
						out.push(Event {
							worker: w,
							action: Action::FinishStopped,
						});
					} else if self.fail_at == Some(y) {
						out.push(Event {
							worker: w,
							action: Action::FinishErr,
						});
					} else {
						out.push(Event {
							worker: w,
							action: Action::FinishOk,
						});
					}
				}
				WorkerPhase::TryCabac => {
					out.push(Event {
						worker: w,
						action: Action::StartCabacDrain,
					});
				}
				WorkerPhase::DrainingCabac { y, item } => {
					let must_break = matches!(item, CabacItem::Err(_)) || self.break_at == Some(y);
					if must_break {
						out.push(Event {
							worker: w,
							action: Action::StepCabacBreak,
						});
					} else {
						out.push(Event {
							worker: w,
							action: Action::StepCabacOk,
						});
						if self.allow_panic && y == 0 {
							out.push(Event {
								worker: w,
								action: Action::PanicCabac,
							});
						}
					}
				}
				WorkerPhase::TryDeblock => {
					out.push(Event {
						worker: w,
						action: Action::StartDeblockDrain,
					});
				}
				WorkerPhase::DrainingDeblock { .. } => {
					out.push(Event {
						worker: w,
						action: Action::StepDeblock,
					});
				}
				WorkerPhase::Done => {}
			}
		}
	}

	fn step(&self, Event { worker: w, action }: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let next = cx.mutate();
		match (next.workers[w], action) {
			(WorkerPhase::Idle, Action::AcquireCabac) => match next.cabac.try_acquire(next.stop) {
				Ok(Some(buf)) => next.workers[w] = WorkerPhase::HasCabac(buf),
				Ok(None) => return Err(Disabled),
				Err(()) => next.workers[w] = WorkerPhase::Done,
			},
			(WorkerPhase::HasCabac(row_buf), Action::AcquireDeblock) => match next.deblock.try_acquire(next.stop) {
				Ok(Some(plane_buf)) => next.workers[w] = WorkerPhase::HasBoth(row_buf, plane_buf),
				Ok(None) => return Err(Disabled),
				Err(()) => {
					next.cabac.release(row_buf);
					next.workers[w] = WorkerPhase::Done;
				}
			},
			(WorkerPhase::HasBoth(row_buf, plane_buf), Action::ClaimRow) => {
				let y = next.claimed;
				next.claimed += 1;
				if y >= next.height {
					next.cabac.release(row_buf);
					next.deblock.release(plane_buf);
					next.workers[w] = WorkerPhase::Done;
				} else {
					next.workers[w] = WorkerPhase::Working { y, row_buf, plane_buf };
				}
			}
			(WorkerPhase::Working { y, row_buf, plane_buf }, Action::FinishOk) => {
				next.deblock.submit(y, DeblockItem::Ready(plane_buf));
				next.cabac.submit(y, CabacItem::Ok(row_buf));
				next.workers[w] = WorkerPhase::TryCabac;
			}
			(WorkerPhase::Working { y, row_buf, plane_buf }, Action::FinishErr) => {
				next.short_row = Some(next.short_row.map_or(y, |prev| prev.min(y)));
				next.deblock.submit(y, DeblockItem::Failed(plane_buf));
				next.cabac.submit(y, CabacItem::Err(row_buf));
				next.workers[w] = WorkerPhase::TryCabac;
			}
			(WorkerPhase::Working { row_buf, plane_buf, .. }, Action::FinishStopped) => {
				next.cabac.release(row_buf);
				next.deblock.release(plane_buf);
				next.workers[w] = WorkerPhase::Done;
			}
			(WorkerPhase::TryCabac, Action::StartCabacDrain) => {
				if let Some((y, item)) = next.cabac.start_drain(next.stop) {
					next.workers[w] = WorkerPhase::DrainingCabac { y, item };
				} else {
					next.workers[w] = WorkerPhase::TryDeblock;
				}
			}
			(WorkerPhase::DrainingCabac { y, item }, Action::StepCabacOk) => {
				let CabacItem::Ok(row_buf) = item else {
					return Err(Disabled);
				};
				next.cabac_drained.push(y);
				let (more, _, _) = next.cabac.finish_drain_step(y, Some(row_buf), true, next.stop);
				next.workers[w] = match more {
					Some((ny, nitem)) => WorkerPhase::DrainingCabac { y: ny, item: nitem },
					None => WorkerPhase::TryDeblock,
				};
			}
			(WorkerPhase::DrainingCabac { y, item }, Action::StepCabacBreak) => {
				let row_buf = match item {
					CabacItem::Ok(b) | CabacItem::Err(b) => b,
				};
				next.cabac_drained.push(y);
				next.broke_at = Some(y);
				next.abort_all();
				let (more, _, _) = next.cabac.finish_drain_step(y, Some(row_buf), false, next.stop);
				debug_assert!(more.is_none());
				next.workers[w] = WorkerPhase::TryDeblock;
			}
			(WorkerPhase::DrainingCabac { .. }, Action::PanicCabac) => {
				next.panicked = true;
				next.stop = true;
				next.cabac.panic_drain();
				next.deblock.abort();
				next.workers[w] = WorkerPhase::Done;
			}
			(WorkerPhase::TryDeblock, Action::StartDeblockDrain) => {
				if let Some((y, item)) = next.deblock.start_drain(next.stop) {
					next.workers[w] = WorkerPhase::DrainingDeblock { y, item };
				} else {
					next.workers[w] = WorkerPhase::Idle;
				}
			}
			(WorkerPhase::DrainingDeblock { y, item }, Action::StepDeblock) => {
				let (recycled, keep_going) = match item {
					DeblockItem::Ready(plane_buf) => {
						next.deblock_drained.push(y);
						next.deblock.release(plane_buf);
						(None, true)
					}
					DeblockItem::Failed(plane_buf) => (Some(plane_buf), false),
				};
				let (more, _, _) = next.deblock.finish_drain_step(y, recycled, keep_going, next.stop);
				next.workers[w] = match more {
					Some((ny, nitem)) => WorkerPhase::DrainingDeblock { y: ny, item: nitem },
					None => WorkerPhase::Idle,
				};
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if !self.cabac_drained.iter().copied().eq(0..self.cabac_drained.len()) {
			return Err("CabacOutOfOrder");
		}
		if !self.deblock_drained.iter().copied().eq(0..self.deblock_drained.len()) {
			return Err("DeblockOutOfOrder");
		}
		let cabac_drainers = self
			.workers
			.iter()
			.filter(|p| matches!(p, WorkerPhase::DrainingCabac { .. }))
			.count();
		let deblock_drainers = self
			.workers
			.iter()
			.filter(|p| matches!(p, WorkerPhase::DrainingDeblock { .. }))
			.count();
		if cabac_drainers > 1 || (cabac_drainers == 1) != self.cabac.is_draining() {
			return Err("SingleCabacDrainer");
		}
		if deblock_drainers > 1 || (deblock_drainers == 1) != self.deblock.is_draining() {
			return Err("SingleDeblockDrainer");
		}
		if !self.panicked {
			let (c, d) = self.count_buffers();
			if c != self.buffers || d != self.buffers {
				return Err("BufferConservation");
			}
		}
		if let Some(at) = self.broke_at
			&& self.cabac_drained.len() != at + 1
		{
			return Err("ExactBreakOrder");
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if !self.workers.iter().all(|&p| p == WorkerPhase::Done) {
			return Err("Deadlock");
		}
		if self.cabac.is_draining() || self.deblock.is_draining() {
			return Err("StuckDrainer");
		}
		if !self.stop {
			if self.cabac_drained.len() != self.height || self.cabac.next_y() != self.height {
				return Err("LostCabacDrain");
			}
			if self.deblock_drained.len() != self.height || self.deblock.next_y() != self.height {
				return Err("LostDeblockDrain");
			}
		} else if let Some(at) = self.broke_at
			&& !self.panicked
			&& self.cabac_drained.len() != at + 1
		{
			return Err("MissedBreakRow");
		}
		Ok(())
	}
}

/// Normal completion with the tightest legal buffer budget (`buffers == workers`) exhaustively
/// proves zero deadlocks, zero lost drains, CABAC/deblock overlap, and buffer conservation.
#[test]
fn normal_completion_tight_buffers() {
	let init = DualQueueMachine::new(2, 3, 2, None, None, false);
	if let Err(err) = klaw::checker(init)
		.cover_quiet("completed", |s| {
			s.cabac_drained.len() == 3 && s.deblock_drained.len() == 3
		})
		.cover("out_of_order_submit", |s| {
			s.cabac.queued_count() > 0 && s.cabac.next_y() == 0
		})
		.cover("cabac_and_deblock_overlap", |s| {
			s.cabac.is_draining() && s.deblock.is_draining()
		})
		.check()
	{
		panic!("{err}");
	}
}

/// Early break (`Stop::Over` / `Stop::Overflow`) on row 1 always drains rows `0..=1`, aborts
/// cleanly with no deadlock, and conserves every buffer across every interleaving.
#[test]
fn early_break_stops_cleanly() {
	let init = DualQueueMachine::new(2, 3, 2, Some(1), None, false);
	if let Err(err) = klaw::checker(init)
		.cover_quiet("broke_cleanly", |s| s.broke_at == Some(1))
		.check()
	{
		panic!("{err}");
	}
}

/// Mid-row error on row 1 stops deblock at row 1, drains CABAC `0..=1` in exact order, and
/// unblocks every worker without deadlock; a panic inside CABAC drain also never deadlocks.
#[test]
fn mid_row_error_and_panic_never_deadlock() {
	let fail = DualQueueMachine::new(2, 3, 2, None, Some(1), false);
	if let Err(err) = klaw::checker(fail)
		.cover_quiet("failed_cleanly", |s| s.broke_at == Some(1))
		.check()
	{
		panic!("{err}");
	}
	let panic_model = DualQueueMachine::new(2, 3, 2, None, None, true);
	if let Err(err) = klaw::checker(panic_model)
		.cover_quiet("panicked_cleanly", |s| s.panicked)
		.check()
	{
		panic!("{err}");
	}
}

/// Fewer active threads than buffer slots (from caller-only with 0 background workers to a partial
/// pool after a refused thread start) never deadlocks, loses drains, or leaks buffers on normal
/// completion, early break, or mid-row error.
#[test]
fn partial_pool_and_caller_only_never_deadlock() {
	// Caller alone (0 background workers, 4 buffers as if configured for 4 threads).
	for (break_at, fail_at) in [(None, None), (Some(1), None), (None, Some(1))] {
		let init = DualQueueMachine::new(1, 4, 4, break_at, fail_at, false);
		let checker = klaw::checker(init);
		let res = if let Some(at) = break_at.or(fail_at) {
			checker
				.cover_quiet("stopped_cleanly", move |s| s.broke_at == Some(at))
				.check()
		} else {
			checker
				.cover_quiet("completed", |s| {
					s.cabac_drained.len() == 4 && s.deblock_drained.len() == 4
				})
				.check()
		};
		if let Err(err) = res {
			panic!("caller-only break={break_at:?} fail={fail_at:?}: {err}");
		}
	}

	// Partial pool (1 background worker + caller = 2 threads, 4 buffers as if configured for 4 threads).
	let partial = DualQueueMachine::new(2, 3, 4, None, None, false);
	if let Err(err) = klaw::checker(partial)
		.cover_quiet("completed", |s| {
			s.cabac_drained.len() == 3 && s.deblock_drained.len() == 3
		})
		.cover("out_of_order_submit", |s| {
			s.cabac.queued_count() > 0 && s.cabac.next_y() == 0
		})
		.cover("cabac_and_deblock_overlap", |s| {
			s.cabac.is_draining() && s.deblock.is_draining()
		})
		.check()
	{
		panic!("partial pool normal: {err}");
	}
	let partial_break = DualQueueMachine::new(2, 3, 4, Some(1), None, false);
	if let Err(err) = klaw::checker(partial_break)
		.cover_quiet("broke_cleanly", |s| s.broke_at == Some(1))
		.check()
	{
		panic!("partial pool break: {err}");
	}
}
