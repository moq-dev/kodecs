use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;

use super::*;

/// What macroblock (`x`, `y`) leaves in these tests.
fn value(x: usize, y: usize) -> usize {
	1000 * y + x
}

/// Every macroblock sees the neighbours the picture holds, and the rows join from the top, on any
/// number of threads over any size.
#[test]
fn neighbours_and_order() {
	for (width, height) in [(1, 1), (1, 9), (2, 5), (3, 3), (9, 1), (8, 20), (40, 30)] {
		for threads in [1, 2, 3, 8, 50] {
			let mut joined = Vec::new();
			let flow = run(
				&mut vec![(); threads],
				width,
				height,
				|(), row| {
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
				|(), row, result| {
					assert_eq!(result, 2 * row.y);
					assert!(row.done().copied().eq((0..width).map(|x| value(x, row.y))));
					joined.push(row.y);
					ControlFlow::<Infallible>::Continue(())
				},
			);
			assert_eq!(flow, ControlFlow::Continue(()));
			assert!(joined.into_iter().eq(0..height), "{width}x{height} on {threads}");
		}
	}
}

/// A row starts before the one above it ends: the first here waits for the second midway.
#[test]
fn rows_overlap() {
	let (started, waiting) = mpsc::channel();
	let waiting = Mutex::new(waiting);
	let flow = run(
		&mut [(); 2],
		16,
		2,
		|(), row| {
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
		|(), _, ()| ControlFlow::<Infallible>::Continue(()),
	);
	assert_eq!(flow, ControlFlow::Continue(()));
}

/// The first row to break is the one returned, whether it finished or stopped short, and no row
/// after it joins.
#[test]
fn breaks_in_order() {
	let (width, height) = (12, 20);
	for threads in [1, 2, 8] {
		for at in [0, 1, 7, height - 1] {
			for short in [false, true] {
				let mut joined = 0;
				let flow = run(
					&mut vec![(); threads],
					width,
					height,
					|(), row| {
						for x in 0..width {
							row.around()?;
							if short && row.y >= at && x == 5 {
								return Some(true);
							}
							row.push(());
						}
						Some(row.y >= at)
					},
					|(), row, stop| {
						joined += 1;
						if stop {
							ControlFlow::Break(row.y)
						} else {
							ControlFlow::Continue(())
						}
					},
				);
				assert_eq!(flow, ControlFlow::Break(at), "on {threads}");
				assert_eq!(joined, at + 1);
			}
		}
	}
}

/// A panic in either closure reaches the caller instead of leaving the other threads waiting, at
/// the row's start, midway, and with all of it pushed.
#[test]
fn panics_pass_on() {
	let (width, height) = (12, 20);
	for threads in [1, 2, 8] {
		for at in [0, 5, width, width + 1] {
			let result = catch_unwind(AssertUnwindSafe(|| {
				run(
					&mut vec![(); threads],
					width,
					height,
					|(), row| {
						for x in 0..width {
							row.around()?;
							assert!((row.y, x) != (3, at), "in a row");
							row.push(());
						}
						assert!((row.y, width) != (3, at), "after a row");
						Some(())
					},
					|(), row, ()| {
						assert!((row.y, width + 1) != (3, at), "joining a row");
						ControlFlow::<Infallible>::Continue(())
					},
				)
			}));
			assert!(result.is_err(), "on {threads}, at {at}");
		}
	}
}
