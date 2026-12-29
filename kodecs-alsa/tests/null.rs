//! Drives libasound's `null` PCM through the public API.
//! This binary owns its process, so selecting the library here conflicts with no other binary.
#![cfg(target_os = "linux")]

use kodecs_alsa::{Card, Direction, Error, Result, ValueOr, card, device_name::HintIter, pcm::*, poll};
use std::time::Duration;

/// Every test selects the same library, so their order does not matter.
fn load() -> Result<()> {
	let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: the dev shell's KODECS_LIBASOUND is the alsa-lib this crate's bindings target.
	Ok(unsafe { kodecs_alsa::load_from(path) }?)
}

#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn null_pcm() -> Result<()> {
	load()?;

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

	// Walking the whole list, so the iterator must also end.
	let null = HintIter::new(None, c"pcm")?.filter(|hint| hint.name.as_deref() == Some("null"));
	assert_eq!(null.count(), 1);
	Ok(())
}

fn refused<T: std::fmt::Debug>(result: Result<T>) {
	assert!(matches!(result, Err(Error::Alsa(_, libc::EINVAL))), "{result:?}");
}

/// A host without a sound card has none to list, and ALSA ends the list with -1.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn cards_have_real_indices() -> Result<()> {
	load()?;
	assert_eq!(Card::new(3).get_index(), 3);
	for card in card::Iter::new() {
		assert!(card?.get_index() >= 0);
	}
	Ok(())
}

/// Each setter narrows the space, and each getter reads back what it chose.
#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn negotiation_narrows_the_space() -> Result<()> {
	load()?;
	let mut config = PlaybackConfig::<i16>::open(c"null", false)?;
	assert!(config.get_rate_resample()?);
	config.set_rate_resample(false)?;
	assert!(!config.get_rate_resample()?);
	config.set_channels(2)?;
	refused(config.test_channels(3));
	refused(config.set_channels(3));
	config.set_rate(48_000, ValueOr::Nearest)?;
	refused(config.test_rate(44_100));
	refused(config.set_rate(44_100, ValueOr::Nearest));

	// Open dimensions have bounds but no single value.
	refused(config.get_period_size());
	refused(config.get_period_time());
	refused(config.get_buffer_size());
	assert!(config.get_period_size_min()? < config.get_period_size_max()?);
	assert!(config.get_buffer_size_min()? < config.get_buffer_size_max()?);

	assert_eq!(config.set_period_time_near(10_000, ValueOr::Nearest)?, 10_000);
	assert_eq!(config.get_period_time()?, 10_000);
	assert_eq!(config.get_period_size()?, 480);
	assert_eq!(
		(config.get_period_size_min()?, config.get_period_size_max()?),
		(480, 480)
	);
	assert_eq!(config.set_periods_near(4, ValueOr::Nearest)?, 4);
	refused(config.set_periods(5, ValueOr::Nearest));
	assert_eq!(config.get_buffer_size()?, 1_920);
	assert_eq!(
		(config.get_buffer_size_min()?, config.get_buffer_size_max()?),
		(1_920, 1_920)
	);

	let mut config = CaptureConfig::<i16>::open(c"null", false)?;
	config.set_rate(48_000, ValueOr::Nearest)?;
	assert_eq!(config.set_buffer_time_near(20_000, ValueOr::Nearest)?, 20_000);
	assert_eq!(config.get_buffer_size()?, 960);

	let mut config = CaptureConfig::<i16>::open(c"null", false)?;
	assert_eq!(config.set_period_size_near(100, ValueOr::Nearest)?, 100);
	assert_eq!(config.set_buffer_size_near(1_000)?, 1_000);
	config.set_periods(10, ValueOr::Nearest)
}

#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn stream_controls_change_state() -> Result<()> {
	load()?;
	let mut pcm = start(PlaybackConfig::<i16>::open(c"null", false)?, poll::Flags::OUT)?;
	let info = pcm.info()?;
	assert_eq!(info.get_card(), -1);
	assert_eq!((info.get_device(), info.get_subdevice()), (0, 0));
	assert_eq!(
		(info.get_id()?, info.get_name()?, info.get_subdevice_name()?),
		("null", "null", "null")
	);
	assert_eq!(info.get_stream()?, Direction::Playback);
	assert_eq!((info.get_subdevices_count(), info.get_subdevices_avail()), (1, 0));

	assert_eq!(
		(pcm.avail()?, pcm.avail_update()?, pcm.avail_delay()?),
		(256, 256, (256, 0))
	);
	assert_eq!(pcm.status()?.get_avail(), 256);
	pcm.pause(true)?;
	assert_eq!(pcm.state()?, State::Paused);
	pcm.pause(false)?;
	assert_eq!(pcm.state()?, State::Running);
	pcm.drain()?;
	assert_eq!(pcm.state()?, State::Setup);
	pcm.recover(Error::Alsa("write", libc::EPIPE), true)?;
	assert_eq!(pcm.state()?, State::Prepared);
	// Zero is no error to recover from.
	assert!(matches!(
		pcm.recover(Error::Alsa("write", 0), true),
		Err(Error::Alsa("write", 0))
	));

	pcm.configure_sw(|sw| {
		let boundary = sw.get_boundary()?;
		assert!(boundary > 256 && boundary.is_multiple_of(256));
		sw.set_start_threshold(128)?;
		sw.set_stop_threshold(boundary)?;
		sw.set_tstamp_mode(false)
	})?;
	pcm.configure_sw(|sw| {
		assert_eq!(sw.get_start_threshold()?, 128);
		assert_eq!(sw.get_stop_threshold()?, sw.get_boundary()?);
		assert!(!sw.get_tstamp_mode()?);
		Ok(())
	})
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
	assert!(pcm.can_pause());
	assert!(pcm.can_resume());
	assert!(pcm.supports_audio_ts_type(AudioTstampType::Default));
	assert!(!pcm.supports_audio_ts_type(AudioTstampType::Link));
	pcm.configure_sw(|sw| {
		sw.set_tstamp_mode(true)?;
		sw.set_tstamp_type(TstampType::Monotonic)?;
		sw.set_avail_min(96)
	})?;
	let refused = pcm.configure_sw(|sw| {
		sw.set_avail_min(128)?;
		Err(Error::Alsa("cancel", libc::ECANCELED))
	});
	assert!(matches!(refused, Err(Error::Alsa("cancel", libc::ECANCELED))));
	pcm.configure_sw(|sw| {
		assert_eq!(sw.get_avail_min()?, 96);
		assert!(sw.get_tstamp_mode()?);
		Ok(())
	})?;
	pcm.start()?;
	assert_eq!(pcm.state()?, State::Running);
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
