//! Misuses streams whose ALSA plugins kill the process instead of returning an error.
//!
//! libasound reads its configuration path from the environment, and a crash takes its whole process
//! down, so each stream runs in a child: this binary again, filtered to the same test.
#![cfg(target_os = "linux")]

use kodecs_alsa::{Direction, Error, PCM, Result, ValueOr, pcm::*, poll::Descriptors};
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
	if !child() {
		spawn("null_plugin", "pcm.test { type null }");
	}
}

/// alsa-lib's rate converter divides by its period size, which is zero until `hw_params`.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn rate_plugin() {
	if !child() {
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
	if child() {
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

/// Misuse the configured PCM in both directions, or return false outside a child.
fn child() -> bool {
	let Some(name) = std::env::var_os(CHILD) else {
		return false;
	};
	let library = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: the dev shell's `KODECS_LIBASOUND` is the alsa-lib this crate's bindings target.
	unsafe { kodecs_alsa::load_from(library) }.unwrap();
	let name = CString::new(name.as_bytes()).unwrap();
	for direction in [Direction::Playback, Direction::Capture] {
		println!("{direction:?}");
		misuse(&mut PCM::open(&name, direction, true).unwrap());
	}
	true
}

/// Call everything a stream offers before `hw_params`, and `revents` with the wrong descriptors.
fn misuse(pcm: &mut PCM) {
	fn errno<T: std::fmt::Debug>(call: &str, result: Result<T>) -> i32 {
		match result {
			Err(Error::Alsa(_, errno)) => errno,
			other => panic!("{call}: {other:?}"),
		}
	}
	// Printed before each call, so a crash names its culprit.
	macro_rules! call {
		($pcm:ident: $($call:ident $(::<$sample:ty>)? ($($arg:expr),*))*) => {$(
			println!("{}", stringify!($call));
			let _ = $pcm.$call$(::<$sample>)?($($arg),*);
		)*};
	}

	assert_eq!(pcm.state().unwrap(), State::Open);
	let mut descriptors = pcm.get().unwrap();
	println!("revents, one too many");
	let mut extra = descriptors.clone();
	extra.push(extra[0]);
	assert_eq!(errno("extra revents", pcm.revents(&mut extra)), libc::EINVAL);
	println!("revents, none");
	assert_eq!(errno("empty revents", pcm.revents(&mut [])), libc::EINVAL);
	println!("revents");
	assert_eq!(errno("early revents", pcm.revents(&mut descriptors)), libc::EBADFD);
	println!("avail_update");
	assert_eq!(errno("early avail_update", pcm.avail_update()), libc::EBADFD);

	{
		let pcm: &PCM = pcm;
		call! { pcm:
			start() drop() pause(true) pause(false) resume() drain() prepare() reset()
			recover(-libc::EPIPE, true) recover(-libc::ESTRPIPE, true) wait(Some(0))
			avail() avail_delay() delay() status() hw_params_current() sw_params_current()
			get_params() info() fill(&mut [])
		}
		println!("unset hardware parameters");
		let hw = HwParams::any(pcm).unwrap();
		let _ = (hw.can_pause(), hw.can_resume());
		let _ = hw.supports_audio_ts_type(AudioTstampType::Link);
		let _ = (hw.get_rate(), hw.get_buffer_size(), hw.get_period_time());
		let _ = hw.set_rate_near(48_000, ValueOr::Nearest);
		println!("set_format unknown");
		assert!(matches!(
			hw.set_format(Format::Unknown),
			Err(Error::Alsa("snd_pcm_hw_params_set_format", libc::EINVAL))
		));
		println!("test_format unknown");
		assert!(matches!(
			hw.test_format(Format::Unknown),
			Err(Error::Alsa("snd_pcm_hw_params_test_format", libc::EINVAL))
		));
	}
	call! { pcm: io_checked::<i16>() }
}
