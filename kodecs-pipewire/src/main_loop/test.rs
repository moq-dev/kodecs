use std::{
	cell::{Cell, RefCell},
	rc::Rc,
	time::Duration,
};

use crate::{loop_::Timeout, main_loop::MainLoopRc, tests::run};

fn mainloop() -> MainLoopRc {
	crate::loader::load_test();
	MainLoopRc::new(None).unwrap()
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn quit_before_run_ends_only_that_run() {
	let mainloop = mainloop();
	let fired = Rc::new(Cell::new(0));
	let timer = mainloop.loop_().add_timer({
		let (fired, mainloop) = (fired.clone(), mainloop.downgrade());
		move |_| {
			fired.set(fired.get() + 1);
			mainloop.upgrade().unwrap().quit();
		}
	});
	timer
		.update_timer(Some(Duration::from_nanos(1)), None)
		.into_result()
		.unwrap();
	mainloop.quit();
	mainloop.quit();
	run(&mainloop);
	assert_eq!(fired.get(), 0);
	run(&mainloop);
	assert_eq!(fired.get(), 1);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn quit_ends_the_innermost_run() {
	let mainloop = mainloop();
	let log = Rc::new(RefCell::new(Vec::new()));
	let timer = mainloop.loop_().add_timer({
		let (log, mainloop) = (log.clone(), mainloop.downgrade());
		move |_| {
			let mainloop = mainloop.upgrade().unwrap();
			if log.borrow().is_empty() {
				log.borrow_mut().push("outer");
				mainloop.run();
				log.borrow_mut().push("resumed");
			} else {
				log.borrow_mut().push("inner");
			}
			mainloop.quit();
		}
	});
	let soon = Some(Duration::from_millis(1));
	timer.update_timer(soon, soon).into_result().unwrap();
	run(&mainloop);
	assert_eq!(*log.borrow(), ["outer", "inner", "resumed"]);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn iterate_counts_dispatched_sources() {
	let mainloop = mainloop();
	assert_eq!(mainloop.loop_().iterate(Timeout::None).unwrap(), 0);
	let timer = mainloop.loop_().add_timer(|_| ());
	timer
		.update_timer(Some(Duration::from_nanos(1)), None)
		.into_result()
		.unwrap();
	assert_eq!(mainloop.loop_().iterate(Timeout::Infinite).unwrap(), 1);
}
