use std::{
	os::unix::{net::UnixStream, process::ExitStatusExt},
	process::Command,
	rc::Rc,
};

use crate::{main_loop::MainLoopRc, spa::support::system::IoFlags};

const CHILD: &str = "KODECS_PIPEWIRE_SOURCE_ABORT_CHILD";

/// A source libpipewire cannot create aborts the process with its errno instead of returning
/// into a loop libpipewire left corrupt.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn failed_source_aborts_with_errno() {
	if std::env::var_os(CHILD).is_some() {
		crate::loader::load_test();
		crate::init();
		let mainloop = MainLoopRc::new(None).unwrap();
		// epoll refuses a descriptor it already polls.
		let io = Rc::new(UnixStream::pair().unwrap().0);
		let _first = mainloop.loop_().add_io(io.clone(), IoFlags::IN, |_| ());
		let _second = mainloop.loop_().add_io(io, IoFlags::IN, |_| ());
		// Reaching here means the failure was not caught; exit cleanly so the parent fails.
		std::process::exit(0);
	}

	let output = Command::new(std::env::current_exe().unwrap())
		.args(["--exact", "loop_::test::failed_source_aborts_with_errno", "--nocapture"])
		.env(CHILD, "1")
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{stderr}");
	assert!(
		stderr.contains(&std::io::Error::from_raw_os_error(libc::EEXIST).to_string()),
		"{stderr}"
	);
}
