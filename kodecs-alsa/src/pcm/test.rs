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
