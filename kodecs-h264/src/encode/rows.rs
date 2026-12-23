//! Rows of macroblocks worked on by several threads at once, each row a little behind the one
//! above it, which it reads.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};

/// What a macroblock leaves for later ones, once it is done, or `None` once it never will be.
type Cell<T> = OnceLock<Option<T>>;

/// What the macroblock of `cell` left, if it is done.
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
pub struct Row<'a, T> {
	/// Its index, from the top.
	pub y: usize,
	/// The row above's macroblocks, none for the first row.
	above: &'a [Cell<T>],
	cells: &'a [Cell<T>],
	/// The macroblocks done.
	done: usize,
	stop: &'a AtomicBool,
}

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

	/// What each macroblock done left.
	pub fn done(&self) -> impl Iterator<Item = &T> {
		self.cells[..self.done].iter().filter_map(done)
	}
}

impl<T> Drop for Row<'_, T> {
	/// Releases the row below, if it waits for macroblocks this row stopped short of.
	fn drop(&mut self) {
		while self.done < self.cells.len() {
			self.set(None);
		}
	}
}

/// What one thread at a time holds, in the rows' order.
struct Turn<J, B> {
	/// The row whose turn it is.
	y: usize,
	join: J,
	broke: Option<B>,
}

/// Wakes the threads waiting for a turn that a panic on this one keeps from coming.
struct Unwind<'a, J, B> {
	stop: &'a AtomicBool,
	turn: &'a Mutex<Turn<J, B>>,
	next: &'a Condvar,
}

impl<J, B> Drop for Unwind<'_, J, B> {
	fn drop(&mut self) {
		if std::thread::panicking() {
			// Under the lock, so no thread is between seeing `stop` unset and waiting.
			let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
			self.stop.store(true, Ordering::Relaxed);
			self.next.notify_all();
		}
	}
}

/// Works through `height` rows of `width` macroblocks on a thread for each of `workers`, this one
/// among them, top row first.
///
/// `work` [pushes](Row::push) each macroblock of its row after reading its
/// [neighbours](Row::around), returning `None` if those stop short. `join` then takes each row's
/// result with its worker, a row at a time from the top, and the first to break stops every row
/// and is returned. A row whose `work` pushes too few macroblocks must break.
///
/// Which worker takes a row, and when, varies, so nothing either closure writes may depend on it.
/// A thread the system refuses to start leaves its rows to the others.
pub fn run<W: Send, T: Send + Sync, R, B: Send>(
	workers: &mut [W],
	width: usize,
	height: usize,
	work: impl Fn(&mut W, &mut Row<'_, T>) -> Option<R> + Sync,
	join: impl FnMut(&mut W, &Row<'_, T>, R) -> ControlFlow<B> + Send,
) -> ControlFlow<B> {
	let mut cells = Vec::new();
	cells.resize_with(width * height, Cell::new);
	let cells: Vec<&[Cell<T>]> = cells.chunks(width).collect();
	let (claimed, stop, next) = (AtomicUsize::new(0), AtomicBool::new(false), Condvar::new());
	let turn = Mutex::new(Turn {
		y: 0,
		join,
		broke: None,
	});
	let thread = |worker: &mut W| {
		let _unwind = Unwind {
			stop: &stop,
			turn: &turn,
			next: &next,
		};
		loop {
			let y = claimed.fetch_add(1, Ordering::Relaxed);
			let Some(&row) = cells.get(y) else { return };
			let mut row = Row {
				y,
				above: y.checked_sub(1).map_or(&[], |y| cells[y]),
				cells: row,
				done: 0,
				stop: &stop,
			};
			let Some(result) = work(worker, &mut row) else { return };
			// Another thread's panic poisons the lock, and the scope passes it on.
			let Ok(turn) = turn.lock() else { return };
			let waiting = next.wait_while(turn, |turn| turn.y != y && !stop.load(Ordering::Relaxed));
			let Ok(mut turn) = waiting else { return };
			if stop.load(Ordering::Relaxed) {
				return;
			}
			turn.y += 1;
			if let ControlFlow::Break(broke) = (turn.join)(worker, &row, result) {
				turn.broke = Some(broke);
				stop.store(true, Ordering::Relaxed);
			}
			drop(turn);
			next.notify_all();
		}
	};
	let (first, rest) = workers.split_first_mut().expect("a worker");
	std::thread::scope(|scope| {
		for worker in rest {
			let started = std::thread::Builder::new()
				.name("kodecs-h264".into())
				.spawn_scoped(scope, || thread(worker));
			if started.is_err() {
				break;
			}
		}
		thread(first);
	});
	let turn = turn.into_inner().expect("the scope passes on a panic");
	match turn.broke {
		Some(broke) => ControlFlow::Break(broke),
		None => {
			assert_eq!(turn.y, height, "a row stopped short without breaking");
			ControlFlow::Continue(())
		}
	}
}

#[cfg(test)]
mod test;
