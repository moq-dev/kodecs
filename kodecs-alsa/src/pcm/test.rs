use super::*;

#[test]
fn unknown_state() {
	assert_eq!(
		State::from_c_int(State::Running as c_int, "state").unwrap(),
		State::Running
	);
	assert!(matches!(
		State::from_c_int(1_000, "snd_pcm_state"),
		Err(Error::Alsa("snd_pcm_state", libc::ENOTSUP))
	));
}

#[test]
fn unknown_stream() {
	assert_eq!(
		direction_from_c(alsa::SND_PCM_STREAM_CAPTURE).unwrap(),
		Direction::Capture
	);
	assert_eq!(
		direction_from_c(alsa::SND_PCM_STREAM_PLAYBACK).unwrap(),
		Direction::Playback
	);
	assert!(matches!(
		direction_from_c(1_000),
		Err(Error::Alsa("snd_pcm_info_get_stream", libc::ENOTSUP))
	));
}

#[test]
fn format_codes() {
	for &format in Format::all() {
		assert_eq!(Format::from_c_int(format as c_int, "format").unwrap(), format);
	}
	for code in [alsa::SND_PCM_FORMAT_UNKNOWN, 1_000] {
		assert!(matches!(
			Format::from_c_int(code, "format"),
			Err(Error::Alsa("format", libc::ENOTSUP))
		));
	}
}

/// What `Ctl::pcm_info` asks a card about.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn info_selects_a_subdevice() {
	let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: the dev shell's KODECS_LIBASOUND is the alsa-lib this crate's bindings target.
	unsafe { crate::load_from(path) }.unwrap();
	let mut info = Info::new().unwrap();
	info.set_device(3);
	info.set_subdevice(5);
	assert_eq!((info.get_device(), info.get_subdevice()), (3, 5));
	for direction in [Direction::Capture, Direction::Playback] {
		info.set_stream(direction);
		assert_eq!(info.get_stream().unwrap(), direction);
	}
}
