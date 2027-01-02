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

#[test]
fn installed_layout() {
	use crate::api::{LayoutError, layout};
	for code in (alsa::SND_PCM_FORMAT_UNKNOWN..=alsa::SND_PCM_FORMAT_LAST + 1).chain([i32::MIN, i32::MAX]) {
		let format = Format::from_c_int(code, "format").ok();
		for access in (0..=alsa::SND_PCM_ACCESS_LAST).chain([u32::MAX]) {
			for &expected in Format::all() {
				if cfg!(miri) && expected != Format::S8 && Some(expected) != format {
					continue;
				}
				let oracle = match format {
					None => Err(LayoutError::UnknownFormat),
					Some(f) if f == expected && access == alsa::SND_PCM_ACCESS_RW_INTERLEAVED => Ok(()),
					Some(_) => Err(LayoutError::Mismatch),
				};
				assert_eq!(layout(code, expected as i32, access), oracle);
			}
		}
	}
}

#[test]
fn interleaved_frames() {
	for channels in [1, 2, 3, 8, 255, 65536, i32::MAX as u32, 1 << 31, u32::MAX] {
		let width = channels as usize;
		for samples in [
			0,
			1,
			width - 1,
			width,
			width.saturating_add(1),
			isize::MAX as usize,
			u32::MAX as usize,
			usize::MAX - 1,
			usize::MAX,
		] {
			let oracle = samples.is_multiple_of(width).then(|| samples / width);
			assert_eq!(crate::api::frames(samples, channels), oracle);
		}
	}
	assert_eq!(crate::api::frames(0, 0), None);
	assert_eq!(crate::api::frames(usize::MAX, 0), None);
}
