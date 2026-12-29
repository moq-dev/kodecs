//! Exercise plugins that can crash on an invalid format, descriptor count or uninstalled PCM.
//!
//! libasound reads its configuration path from the environment, and a crash takes its whole process
//! down, so each stream runs in a child: this binary again, filtered to the same test.
#![cfg(target_os = "linux")]

use kodecs_alsa::{ValueOr, pcm::*};
use std::{
	ffi::CString,
	os::unix::{ffi::OsStrExt, net::UnixListener},
	path::{Path, PathBuf},
	process::Command,
};

/// Names the PCM a child opens.
const CHILD: &str = "KODECS_ALSA_TEST_PCM";

/// alsa-lib asserts when it uses the unknown format (-1) as a mask index.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn null_plugin() {
	if !child(true) {
		spawn("null_plugin", "pcm.test { type null }");
	}
}

/// alsa-lib's rate converter divides by its period size, which is zero until `hw_params`.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn rate_plugin() {
	if child(true) {
		// The converter takes only linear formats, unlike the null PCM behind it.
		let builder = PlaybackBuilder::open(c"test", true).unwrap();
		assert!(!builder.test_format::<f32>().unwrap());
		assert!(!builder.test_raw_format(Format::MuLaw).unwrap());
	} else {
		spawn(
			"rate_plugin",
			"pcm.test { type rate slave { pcm { type null } rate 44100 } }",
		);
	}
}

/// PipeWire's plugin asserts that `revents` gets one descriptor. It opens once its socket connects,
/// without waiting for a reply, so a listener stands in for the daemon.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn pipewire_plugin() {
	if child(false) {
		return;
	}
	let library = std::env::var_os("KODECS_LIBPIPEWIRE").expect("Linux tests require KODECS_LIBPIPEWIRE");
	let plugin = Path::new(&library).with_file_name("alsa-lib/libasound_module_pcm_pipewire.so");
	assert!(plugin.exists(), "{} is missing", plugin.display());
	// Not `temp_dir()`: a deep `TMPDIR` pushes the socket past the `sun_path` limit.
	let dir = Dir::new(Path::new("/tmp"), "pipewire");
	let socket = dir.0.join("socket");
	let _listener = UnixListener::bind(&socket).unwrap();
	spawn(
		"pipewire_plugin",
		&format!("pcm_type.pipewire {{ lib {plugin:?} }}\npcm.test {{ type pipewire server {socket:?} }}"),
	);
}

/// A directory this process owns until drop.
struct Dir(PathBuf);

impl Dir {
	fn new(parent: &Path, name: &str) -> Self {
		let dir = parent.join(format!("kodecs-alsa-{}-{name}", std::process::id()));
		// An aborted run can leave its directory to a later process with the same PID.
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir(&dir).unwrap();
		Self(dir)
	}
}

impl Drop for Dir {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// Rerun `test` in a child whose whole ALSA configuration is `config`.
fn spawn(test: &str, config: &str) {
	let dir = Dir::new(&std::env::temp_dir(), test);
	let path = dir.0.join("asound.conf");
	std::fs::write(&path, config).unwrap();
	let output = Command::new(std::env::current_exe().unwrap())
		.args(["--exact", test, "--nocapture"])
		.env("ALSA_CONFIG_PATH", &path)
		.env(CHILD, "test")
		.output()
		.unwrap();
	assert!(
		output.status.success(),
		"{}\n{}{}",
		output.status,
		String::from_utf8_lossy(&output.stdout),
		String::from_utf8_lossy(&output.stderr)
	);
}

/// The stub PipeWire socket only accepts a connection. Installing parameters
/// requires a daemon, so exercise all the steps up to that point there.
fn child(install: bool) -> bool {
	let Some(name) = std::env::var_os(CHILD) else {
		return false;
	};
	let library = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: the dev shell's KODECS_LIBASOUND is the alsa-lib this crate's bindings target.
	unsafe { kodecs_alsa::load_from(library) }.unwrap();
	let name = CString::new(name.as_bytes()).unwrap();
	exercise(PlaybackBuilder::open(&name, true).unwrap(), install);
	exercise(CaptureBuilder::open(&name, true).unwrap(), install);
	true
}

fn exercise<D>(builder: Builder<D>, install: bool) {
	for &format in Format::all() {
		builder.test_raw_format(format).unwrap();
	}
	assert!(builder.test_format::<i16>().unwrap());
	let mut config = builder.select_format::<i16>().unwrap();
	config.set_channels(2).unwrap();
	config.set_rate(48_000, ValueOr::Nearest).unwrap();
	if install {
		let stream = config.install().unwrap();
		stream.avail_update().unwrap();
		let mut descriptors = stream.poll_fds().unwrap();
		descriptors.poll(Some(std::time::Duration::ZERO)).unwrap();
		descriptors.revents().unwrap();
	}
}
