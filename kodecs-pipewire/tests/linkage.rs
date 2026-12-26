#![cfg(target_os = "linux")]

#[test]
#[cfg_attr(miri, ignore = "spawns readelf, which Miri cannot run")]
fn no_pipewire_needed() {
	// Reference the public loader so the binary includes the library dispatch.
	std::hint::black_box(kodecs_pipewire::load as fn() -> _);
	let output = std::process::Command::new("readelf")
		.arg("-d")
		.arg(std::env::current_exe().unwrap())
		.output()
		.unwrap();
	assert!(output.status.success());
	let dynamic = String::from_utf8(output.stdout).unwrap();
	assert!(dynamic.lines().any(|line| line.contains("NEEDED")));
	assert!(
		!dynamic
			.lines()
			.any(|line| line.contains("NEEDED") && line.contains("libpipewire"))
	);
}

/// Each entry point must work as the first call in a fresh process. Make the dev shell's
/// library discoverable by soname only for the child doing that lookup.
#[test]
#[cfg_attr(miri, ignore = "spawns a process and calls dlopen")]
fn first_load() {
	const MODE: &str = "KODECS_PIPEWIRE_FIRST_LOAD";
	if let Ok(mode) = std::env::var(MODE) {
		if mode == "explicit" {
			kodecs_pipewire::load().unwrap();
		}
		let _mainloop = kodecs_pipewire::main_loop::MainLoopRc::new(None).unwrap();
		kodecs_pipewire::load().unwrap();
		return;
	}

	let path = std::path::PathBuf::from(std::env::var_os("KODECS_LIBPIPEWIRE").unwrap());
	for mode in ["lazy", "explicit"] {
		let status = std::process::Command::new(std::env::current_exe().unwrap())
			.args(["--exact", "first_load"])
			.env(MODE, mode)
			.env("LD_LIBRARY_PATH", path.parent().unwrap())
			.status()
			.unwrap();
		assert!(status.success(), "{mode}: {status}");
	}
}
