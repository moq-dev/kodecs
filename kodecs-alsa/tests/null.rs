//! Drives libasound's `null` PCM through the public API.
//! This binary owns its process, so selecting the library here conflicts with no other test.
#![cfg(target_os = "linux")]

use kodecs_alsa::{Error, Result, ValueOr, device_name::HintIter, pcm::*, poll};
use std::time::Duration;

#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn null_pcm() -> Result<()> {
	let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: the dev shell's KODECS_LIBASOUND is the alsa-lib this crate's bindings target.
	unsafe { kodecs_alsa::load_from(path) }?;

	let builder = PlaybackBuilder::open(c"null", false)?;
	assert!(builder.test_format::<f32>()?);
	assert!(builder.test_raw_format(Format::s16())?);
	let mut playback = start(builder.select_format::<i16>()?, poll::Flags::OUT)?;
	assert!(matches!(playback.write(&[1; 127]), Err(Error::Alsa(_, libc::EINVAL))));
	assert_eq!(playback.write(&[1; 128])?, 64);
	check_status(&playback)?;
	playback.abort()?;
	assert_eq!(playback.state()?, State::Setup);
	playback.prepare()?;
	assert_eq!(playback.state()?, State::Prepared);
	playback.recover(Error::Alsa("write", libc::EINTR), true)?;
	assert!(matches!(
		playback.recover(Error::Alsa("bad errno", i32::MIN), true),
		Err(Error::Alsa("bad errno", i32::MIN))
	));

	let mut capture = start(CaptureConfig::<i16>::open(c"null", false)?, poll::Flags::IN)?;
	let mut samples = [1; 128];
	assert!(matches!(
		capture.read(&mut samples[..127]),
		Err(Error::Alsa(_, libc::EINVAL))
	));
	assert_eq!(capture.read(&mut samples)?, 64);
	check_status(&capture)?;
	capture.abort()?;

	// ALSA may pick the channels itself if the caller leaves that dimension open.
	let mut mono = PlaybackConfig::<f32>::open(c"null", false)?;
	mono.set_rate(48_000, ValueOr::Nearest)?;
	assert!(mono.get_channels().is_err());
	let mut stream = mono.install()?;
	assert!(stream.channels() > 0);
	assert_eq!(stream.write(&vec![0.0; stream.channels() as usize])?, 1);

	assert!(HintIter::new(None, c"pcm")?.any(|hint| hint.name.as_deref() == Some("null")));
	Ok(())
}

fn start<D>(mut config: Config<D, i16>, ready: poll::Flags) -> Result<Stream<D, i16>> {
	config.test_channels(2)?;
	assert_eq!(config.set_channels_near(2)?, 2);
	assert_eq!(config.channels_bounds()?, (2, 2));
	config.test_rate(48_000)?;
	assert_eq!(config.set_rate_near(48_000, ValueOr::Nearest)?, 48_000);
	assert_eq!(config.rate_bounds()?, (48_000, 48_000));
	config.set_period_size(64, ValueOr::Nearest)?;
	config.set_buffer_size(256)?;
	let mut pcm = config.install()?;
	assert_eq!(pcm.state()?, State::Prepared);
	assert_eq!((pcm.channels(), pcm.rate()), (2, 48_000));
	assert_eq!(pcm.get_params()?, (256, 64));
	let _ = (
		pcm.can_pause(),
		pcm.can_resume(),
		pcm.supports_audio_ts_type(AudioTstampType::Link),
	);
	pcm.configure_sw(|sw| {
		sw.set_tstamp_mode(true)?;
		sw.set_tstamp_type(TstampType::Monotonic)?;
		sw.set_avail_min(64)
	})?;
	let refused = pcm.configure_sw(|sw| {
		sw.set_avail_min(128)?;
		Err(Error::Alsa("cancel", libc::ECANCELED))
	});
	assert!(matches!(refused, Err(Error::Alsa("cancel", libc::ECANCELED))));
	pcm.configure_sw(|sw| {
		assert_eq!(sw.get_avail_min()?, 64);
		assert!(sw.get_tstamp_mode()?);
		Ok(())
	})?;
	pcm.start()?;
	assert!(pcm.wait(Some(Duration::ZERO))?);
	assert!(matches!(
		pcm.wait(Some(Duration::MAX)),
		Err(Error::Alsa(_, libc::EINVAL))
	));
	let mut descriptors = pcm.poll_fds()?;
	assert!(descriptors.poll(Some(Duration::ZERO))?.contains(ready));
	assert!(poll::poll(descriptors.as_mut_slice(), Some(Duration::ZERO))? > 0);
	assert!(descriptors.revents()?.contains(ready));
	Ok(pcm)
}

fn check_status<D>(pcm: &Stream<D, i16>) -> Result<()> {
	fn monotonic() -> Duration {
		let mut now = unsafe { std::mem::zeroed() };
		assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) }, 0);
		Duration::new(now.tv_sec.try_into().unwrap(), now.tv_nsec.try_into().unwrap())
	}
	let before = monotonic();
	let status = StatusBuilder::new()
		.audio_htstamp_config(AudioTstampType::Compat, false)
		.build(pcm)?;
	assert_eq!(status.get_state()?, State::Running);
	assert_eq!(pcm.state()?, State::Running);
	let after = monotonic();
	let now = status.get_htstamp();
	assert!(now.tv_nsec < 1_000_000_000);
	assert!((before..=after).contains(&Duration::new(now.tv_sec.try_into().unwrap(), now.tv_nsec)));
	let trigger = status.get_trigger_htstamp();
	assert!(trigger.tv_nsec < 1_000_000_000 && trigger <= now);
	assert_eq!(status.get_audio_htstamp(), Timestamp { tv_sec: 0, tv_nsec: 0 });
	Ok(())
}
