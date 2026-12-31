use std::cell::Cell;

use super::*;

/// A spawned child must not inherit the device.
#[test]
#[cfg_attr(miri, ignore = "opens a file with O_NONBLOCK")]
fn devices_close_on_exec() {
	// Opening touches no V4L2 ioctl, so any node stands in for a camera.
	let device = Device::with_path("/dev/null").expect("open /dev/null");
	let flags = unsafe { libc::fcntl(device.handle.fd(), libc::F_GETFD) };
	assert!(flags >= 0, "F_GETFD: {}", io::Error::last_os_error());
	assert_ne!(flags & libc::FD_CLOEXEC, 0);
}

/// Runs a wait of `length` against a fake clock and a `poll` that never finds
/// anything: each call gives up after the next of `sleeps`, by a signal if its
/// flag is set. Returns the timeouts it passed.
fn idle(length: Duration, sleeps: &[(Duration, bool)]) -> Vec<i32> {
	let start = Instant::now();
	let now = Cell::new(start);
	let mut sleeps = sleeps.iter();
	let mut timeouts = Vec::new();
	let ready = wait(
		Some(start + length),
		|| now.get(),
		|timeout| {
			timeouts.push(timeout);
			let &(sleep, interrupted) = sleeps.next().expect("the wait outlived its deadline");
			now.set(now.get() + sleep);
			if interrupted {
				Err(io::Error::from_raw_os_error(libc::EINTR))
			} else {
				Ok(0)
			}
		},
	);
	assert_eq!(ready.unwrap(), 0);
	assert!(sleeps.next().is_none(), "the wait ended before its deadline");
	timeouts
}

/// Signals must neither end a wait before its deadline nor stretch it past one,
/// which a restart with the full timeout would.
#[test]
fn an_interrupted_wait_keeps_its_deadline() {
	let ms = Duration::from_millis;
	assert_eq!(
		idle(ms(50), &[(ms(20), true), (ms(20), true), (ms(10), false)]),
		[50, 30, 10]
	);
	assert_eq!(idle(ms(50), &[(ms(20), true), (ms(30), true)]), [50, 30]);
}

#[test]
fn a_wait_outlasts_the_longest_poll() {
	let longest = Duration::from_millis(i32::MAX as u64);
	let second = Duration::from_secs(1);
	assert_eq!(
		idle(longest + second, &[(longest, false), (second, false)]),
		[i32::MAX, 1000]
	);
}

/// A deadline already past still finds what is ready.
#[test]
fn a_past_deadline_checks_once() {
	let now = Instant::now();
	assert_eq!(
		wait(Some(now), || now, |timeout| Ok(i16::from(timeout == 0))).unwrap(),
		1
	);
	assert_eq!(idle(Duration::ZERO, &[(Duration::ZERO, false)]), [0]);
}

#[test]
fn a_wait_without_a_deadline_restarts_until_ready() {
	let mut calls = 0;
	let ready = wait(None, Instant::now, |timeout| {
		assert_eq!(timeout, -1);
		calls += 1;
		match calls {
			1 => Err(io::Error::from_raw_os_error(libc::EINTR)),
			_ => Ok(libc::POLLIN),
		}
	});
	assert_eq!(ready.unwrap(), libc::POLLIN);
	assert_eq!(calls, 2);

	let failed = wait(None, Instant::now, |_| Err(io::Error::from_raw_os_error(libc::EBADF)));
	assert_eq!(failed.unwrap_err().raw_os_error(), Some(libc::EBADF));
}

#[test]
fn waits_round_up() {
	assert_eq!(poll_timeout(Duration::ZERO), 0);
	assert_eq!(poll_timeout(Duration::from_nanos(1)), 1);
	assert_eq!(poll_timeout(Duration::from_millis(7)), 7);
	assert_eq!(poll_timeout(Duration::from_micros(7001)), 8);
	assert_eq!(poll_timeout(Duration::MAX), i32::MAX);
}

/// A queue admits one claim at a time, and dropping it frees the queue again.
#[test]
fn a_queue_admits_one_claim_at_a_time() {
	use crate::buffer::Type;

	let device = v4l2::mock::node();
	let capture = device.handle.claim(Type::Capture).expect("claim capture");
	let busy = device.handle.claim(Type::Capture).map(drop);
	assert_eq!(busy.unwrap_err().kind(), io::ErrorKind::ResourceBusy);

	let fed = device.handle.claim(Type::OutputMplane).expect("claim a codec's queue");
	device.handle.claim(Type::CaptureMplane).expect("claim its other queue");

	drop(capture);
	device.handle.claim(Type::Capture).expect("reclaim after drop");
	assert!(device.handle.claim(Type::OutputMplane).is_err());
	drop(fed);
}

mod vivid {
	use crate::format::{Code, Format};

	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn capture_negotiates_an_enumerated_format() {
		let device = crate::io::vivid_node();
		let first = device.formats().next().expect("vivid lists formats").unwrap();
		let requested = Format::new(63, 47, first.fourcc);
		let actual = device.set_format(&requested).unwrap();
		let active = device.format().unwrap();
		assert_eq!(actual.fourcc, requested.fourcc);
		assert_eq!(requested.field(), Code::Default);
		assert_eq!(requested.color().space, Code::Default);
		assert!(matches!(actual.field(), Code::Known(_)));
		assert!(matches!(actual.color().space, Code::Known(_)));
		assert_eq!(actual.color(), active.color());
		assert_eq!(actual.field(), active.field());
		assert_eq!(
			(actual.width, actual.height, actual.fourcc, actual.stride, actual.size),
			(active.width, active.height, active.fourcc, active.stride, active.size)
		);
	}
}
