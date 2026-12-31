use super::*;
use crate::{
	Card, Ctl, Direction, Error, Result, ValueOr, card,
	ctl::DeviceIter,
	device_name::HintIter,
	pcm::*,
	poll::{self, Flags},
};
use std::time::Duration;

fn assert_errno<T>(result: Result<T>, func: &str, errno: c_int) {
	match result {
		Err(Error::Alsa(name, code)) => assert_eq!((name, code), (func, errno)),
		Err(error) => panic!("{func}: {error}"),
		Ok(_) => panic!("{func} must fail"),
	}
}

fn configure<D>(config: &mut Config<D, i16>) -> Result<()> {
	config.set_rate_resample(false)?;
	assert!(!config.get_rate_resample()?);
	config.test_channels(2)?;
	assert_eq!(config.channels_bounds()?, (1, 8));
	assert_eq!(config.set_channels_near(2)?, 2);
	config.set_channels(2)?;
	config.test_rate(48_000)?;
	assert_eq!(config.rate_bounds()?, (8_000, 192_000));
	assert_eq!(config.set_rate_near(48_000, ValueOr::Greater)?, 48_000);
	config.set_rate(48_000, ValueOr::Nearest)?;
	assert_eq!(
		(config.get_period_size_min()?, config.get_period_size_max()?),
		(16, 4_096)
	);
	assert_eq!(config.set_period_time_near(1_000, ValueOr::Less)?, 1_000);
	assert_eq!(config.set_period_size_near(48, ValueOr::Nearest)?, 48);
	config.set_period_size(48, ValueOr::Nearest)?;
	assert_eq!((config.get_period_size()?, config.get_period_time()?), (48, 1_000));
	assert_eq!(
		(config.get_buffer_size_min()?, config.get_buffer_size_max()?),
		(32, 16_384)
	);
	assert_eq!(config.set_periods_near(4, ValueOr::Nearest)?, 4);
	config.set_periods(4, ValueOr::Nearest)?;
	assert_eq!(config.set_buffer_time_near(4_000, ValueOr::Nearest)?, 4_000);
	assert_eq!(config.set_buffer_size_near(192)?, 192);
	config.set_buffer_size(192)?;
	assert_eq!(config.get_buffer_size()?, 192);
	Ok(())
}

/// Call everything an installed stream of either direction has.
fn inspect<D>(pcm: &mut Stream<D, i16>, direction: Direction) -> Result<()> {
	assert_eq!((pcm.channels(), pcm.rate()), (2, 48_000));
	assert_eq!(pcm.get_params()?, (192, 48));
	assert!(pcm.can_pause() && !pcm.can_resume());
	assert!(pcm.supports_audio_ts_type(AudioTstampType::Link));
	pcm.configure_sw(|sw| {
		assert_eq!(sw.get_boundary()?, 192 << 8);
		sw.set_avail_min(48)?;
		sw.set_start_threshold(96)?;
		sw.set_stop_threshold(192)?;
		sw.set_tstamp_mode(true)?;
		sw.set_tstamp_type(TstampType::Monotonic)
	})?;
	pcm.configure_sw(|sw| {
		assert_eq!(sw.get_avail_min()?, 48);
		assert_eq!((sw.get_start_threshold()?, sw.get_stop_threshold()?), (96, 192));
		assert!(sw.get_tstamp_mode()?);
		assert_eq!(sw.get_tstamp_type()?, TstampType::Monotonic);
		Ok(())
	})?;
	pcm.start()?;
	pcm.pause(true)?;
	assert_eq!(pcm.state()?, State::Paused);
	pcm.pause(false)?;
	assert!(pcm.wait(None)?);
	assert!(pcm.avail_update()? > 0 && pcm.avail()? > 0);
	pcm.delay()?;
	assert!(pcm.avail_delay()?.0 > 0);

	let status = StatusBuilder::new()
		.audio_htstamp_config(AudioTstampType::LinkAbsolute, true)
		.build(pcm)?;
	assert_eq!(status.get_state()?, State::Running);
	assert_eq!(status.get_delay(), 0);
	assert!(status.get_avail() > 0);
	assert_eq!(
		status.get_htstamp(),
		Timestamp {
			tv_sec: 1 << 32,
			tv_nsec: 7
		}
	);
	assert_eq!(status.get_trigger_htstamp(), Timestamp { tv_sec: -1, tv_nsec: 5 });
	assert_eq!(status.get_audio_htstamp(), Timestamp { tv_sec: 3, tv_nsec: 1 });
	pcm.status()?;

	let info = pcm.info()?;
	assert_eq!(info.get_stream()?, direction);
	assert_eq!((info.get_card(), info.get_device(), info.get_subdevice()), (0, 0, 0));
	assert_eq!((info.get_id()?, info.get_name()?), ("Mock Analog", "Mock PCM"));
	assert_eq!(info.get_subdevice_name()?, "subdevice #0");
	assert_eq!((info.get_subdevices_count(), info.get_subdevices_avail()), (1, 1));

	let mut fds = pcm.poll_fds()?;
	assert_eq!(fds.revents()?, Flags::empty());
	let last = fds.as_mut_slice().last_mut().unwrap();
	last.revents = last.events | libc::POLLERR;
	let ready = match direction {
		Direction::Playback => Flags::OUT,
		Direction::Capture => Flags::IN,
	};
	assert_eq!(fds.revents()?, ready | Flags::ERR);
	// Miri has no poll.
	if !cfg!(miri) {
		assert_eq!(fds.poll(Some(Duration::ZERO))?, Flags::empty());
		assert_eq!(poll::poll(fds.as_mut_slice(), Some(Duration::ZERO))?, 0);
	}
	Ok(())
}

fn playback() -> Result<()> {
	let builder = PlaybackBuilder::open(c"mock", false)?;
	assert!(builder.test_format::<f64>()?);
	assert!(!builder.test_raw_format(Format::MPEG)?);
	let mut config = builder.select_format::<i16>()?;
	configure(&mut config)?;
	let mut pcm = config.install()?;
	inspect(&mut pcm, Direction::Playback)?;

	let samples: Vec<i16> = (0..200).collect();
	assert_eq!(pcm.write(&samples)?, 100);
	let mut expected = Written::default();
	samples.iter().for_each(|sample| expected.push(&sample.to_ne_bytes()));
	assert_eq!(take_written(), expected);
	assert_eq!(pcm.write(&[])?, 0);

	pcm.reset()?;
	pcm.abort()?;
	pcm.prepare()?;
	pcm.drain()?;
	assert_eq!(pcm.state()?, State::Setup);
	Ok(())
}

fn capture() -> Result<()> {
	let mut config = CaptureConfig::<i16>::open(c"mock", true)?;
	configure(&mut config)?;
	let mut pcm = config.install()?;
	inspect(&mut pcm, Direction::Capture)?;

	// Nonblocking, so one period of the 100 frames.
	let mut samples = [-1_i16; 200];
	assert_eq!(pcm.read(&mut samples)?, 48);
	for (index, sample) in samples[..96].iter().enumerate() {
		assert_eq!(sample.to_ne_bytes(), [recorded(2 * index), recorded(2 * index + 1)]);
	}
	assert!(samples[96..].iter().all(|&sample| sample == -1));
	Ok(())
}

fn enumerate() -> Result<()> {
	let cards = card::Iter::new().collect::<Result<Vec<_>>>()?;
	assert_eq!(cards, [Card::new(0), Card::new(3)]);
	let card = Card::from_name(c"Mock")?;
	assert_eq!(
		(card.get_name()?, card.get_longname()?),
		("Mock".into(), "Mock at nowhere".into())
	);

	let ctl = Ctl::from_card(&card, true)?;
	assert_eq!(DeviceIter::new(&ctl).collect::<Result<Vec<_>>>()?, [0, 2]);
	assert_eq!(ctl.pcm_info(2, 0, Direction::Capture)?.get_device(), 2);

	let hints: Vec<_> = HintIter::new(Some(&card), c"pcm")?.collect();
	assert_eq!(hints.len(), 3);
	Ok(())
}

#[test]
fn playback_runs() {
	install();
	playback().unwrap();
	assert_released();
}

#[test]
fn capture_runs() {
	install();
	capture().unwrap();
	assert_released();
}

#[test]
fn enumeration_runs() {
	install();
	enumerate().unwrap();
	let hints: Vec<_> = HintIter::new(None, c"pcm").unwrap().collect();
	assert_eq!(hints[0].name.as_deref(), Some("default"));
	assert_eq!(hints[0].desc.as_deref(), Some("Default\nBoth directions"));
	assert_eq!(hints[0].direction, None);
	assert_eq!(hints[1].direction, Some(Direction::Playback));
	assert_eq!((&hints[2].desc, hints[2].direction), (&None, Some(Direction::Capture)));
	assert_released();
}

/// Fail each call of each scenario in turn: whatever was open by then is freed once.
#[test]
fn every_call_can_fail() {
	for (scenario, least) in [(playback as fn() -> Result<()>, 80), (capture, 70), (enumerate, 10)] {
		for nth in 0.. {
			install();
			fail_nth(nth, Fault::Errno(libc::ENOMEM));
			let result = scenario();
			assert_released();
			if pending() {
				result.unwrap();
				assert!(nth >= least, "only {nth} calls");
				break;
			}
			// States and hint strings report no errors, and an info string only that it is null.
			if let Err(error) = result {
				assert!(
					matches!(error, Error::Alsa(_, libc::ENOMEM | ENOENT)),
					"call {nth}: {error}"
				);
			}
		}
	}
}

/// A success that leaves the out-pointer null is an error, not an object to use and free.
#[test]
fn null_objects_are_refused() {
	fn stream() -> Playback<i16> {
		PlaybackConfig::open(c"mock", false).unwrap().install().unwrap()
	}
	type Case = (&'static str, fn() -> Result<()>);
	let cases: [Case; 6] = [
		("snd_pcm_open", || PlaybackBuilder::open(c"mock", false).map(drop)),
		("snd_pcm_hw_params_malloc", || {
			CaptureBuilder::open(c"mock", false).map(drop)
		}),
		("snd_pcm_sw_params_malloc", || {
			stream().configure_sw(|_| panic!("there is nothing to edit"))
		}),
		("snd_pcm_status_malloc", || stream().status().map(drop)),
		("snd_pcm_info_malloc", || stream().info().map(drop)),
		("snd_ctl_open", || Ctl::open(c"hw:0", false).map(drop)),
	];
	for (name, case) in cases {
		install();
		fail(name, Fault::Null);
		assert_errno(case(), name, libc::ENOTSUP);
		assert_released();
	}
}

/// Strings the caller owns are freed whether or not they decode, which Miri's leak check sees.
#[test]
fn owned_strings() {
	install();
	let card = Card::new(0);
	fail("snd_card_get_name", Fault::Null);
	assert_errno(card.get_name(), "snd_card_get_name", libc::ENOENT);
	fail("snd_card_get_name", Fault::Value(0));
	assert_errno(card.get_name(), "snd_card_get_name", libc::EILSEQ);
	fail("snd_card_get_longname", Fault::Value(0));
	assert_errno(card.get_longname(), "snd_card_get_longname", libc::EILSEQ);
	assert_errno(Card::new(1).get_name(), "snd_card_get_name", ENODEV);

	fail("snd_device_name_get_hint", Fault::Value(0));
	assert_eq!(
		HintIter::new(None, c"pcm").unwrap().last().unwrap().name.as_deref(),
		Some("hw:0,2")
	);
	fail("snd_device_name_hint", Fault::Null);
	assert_eq!(HintIter::new(None, c"pcm").unwrap().count(), 0);
	assert_released();
}

#[test]
fn borrowed_strings() {
	install();
	let ctl = Ctl::open(c"hw:0", false).unwrap();
	let info = ctl.pcm_info(0, 0, Direction::Playback).unwrap();
	fail("snd_pcm_info_get_id", Fault::Null);
	assert_errno(info.get_id(), "snd_pcm_info_get_id", ENOENT);
	fail("snd_pcm_info_get_name", Fault::Value(0));
	assert_errno(info.get_name(), "snd_pcm_info_get_name", libc::EILSEQ);
	fail("snd_pcm_info_get_stream", Fault::Value(1_000));
	assert_errno(info.get_stream(), "snd_pcm_info_get_stream", libc::ENOTSUP);
	// The info outlives the handle that filled it.
	drop(ctl);
	assert_eq!(info.get_id().unwrap(), "Mock Analog");
	drop(info);
	assert_released();
}

#[test]
fn missing_devices() {
	install();
	assert_errno(PlaybackBuilder::open(c"other", false), "snd_pcm_open", ENOENT);
	let ctl = Ctl::open(c"hw:0", false).unwrap();
	assert_errno(ctl.pcm_info(0, 0, Direction::Capture), "snd_ctl_pcm_info", ENOENT);
	assert_errno(ctl.pcm_info(0, 1, Direction::Playback), "snd_ctl_pcm_info", ENXIO);
	fail("snd_ctl_pcm_next_device", Fault::Value(-2));
	let mut devices = DeviceIter::new(&ctl);
	assert_errno(devices.next().unwrap(), "snd_ctl_pcm_next_device", libc::ENOTSUP);
	assert!(devices.next().is_none());
	drop(ctl);
	assert_released();
}

/// A layout other than the one asked for would make every transfer misread the caller's slice.
#[test]
fn unexpected_layouts_are_refused() {
	for (call, value, error) in [
		("snd_pcm_hw_params_get_format", 1_000, "snd_pcm_hw_params_get_format"),
		(
			"snd_pcm_hw_params_get_format",
			alsa::SND_PCM_FORMAT_FLOAT_LE,
			"installed PCM layout",
		),
		("snd_pcm_hw_params_get_access", 0, "installed PCM layout"),
		("snd_pcm_hw_params_get_channels", 0, "zero PCM channels"),
	] {
		install();
		let config = PlaybackConfig::<i16>::open(c"mock", false).unwrap();
		fail(call, Fault::Value(value));
		assert_errno(config.install(), error, libc::ENOTSUP);
		assert_released();
	}
}

#[test]
fn miscounted_descriptors_are_refused() {
	install();
	let pcm = CaptureConfig::<i16>::open(c"mock", false).unwrap().install().unwrap();
	for (call, value, error) in [
		("snd_pcm_poll_descriptors_count", 0, "no PCM poll descriptors"),
		("snd_pcm_poll_descriptors_count", 1, ""),
		("snd_pcm_poll_descriptors_count", 9, "incomplete PCM poll descriptors"),
		("snd_pcm_poll_descriptors", 1, "incomplete PCM poll descriptors"),
		("snd_pcm_poll_descriptors", 9, "incomplete PCM poll descriptors"),
	] {
		fail(call, Fault::Value(value));
		match error {
			"" => assert_eq!(pcm.poll_fds().unwrap().as_mut_slice().len(), 1),
			error => assert_errno(pcm.poll_fds(), error, libc::ENOTSUP),
		}
	}
	drop(pcm);
	assert_released();
}

#[test]
fn transfers_stop_and_recover() {
	install();
	let mut pcm = PlaybackConfig::<i16>::open(c"mock", false).unwrap().install().unwrap();
	for (errno, state) in [(EPIPE, State::XRun), (ESTRPIPE, State::Suspended)] {
		fail("snd_pcm_writei", Fault::Errno(errno));
		let error = pcm.write(&[0; 4]).unwrap_err();
		assert_eq!(pcm.state().unwrap(), state);
		assert_errno(pcm.write(&[0; 4]), "snd_pcm_writei", errno);
		pcm.recover(error, true).unwrap();
		assert_eq!(pcm.state().unwrap(), State::Prepared);
	}
	fail("snd_pcm_writei", Fault::Errno(ESTRPIPE));
	pcm.write(&[0; 4]).unwrap_err();
	pcm.resume().unwrap();
	assert_errno(
		pcm.recover(Error::Alsa("write", EAGAIN), true),
		"snd_pcm_recover",
		EAGAIN,
	);

	take_written();
	fail("snd_pcm_writei", Fault::Value(3));
	assert_eq!(pcm.write(&[0; 8]).unwrap(), 3);
	assert_eq!(take_written().len, 3 * 2);
	fail("snd_pcm_state", Fault::Value(1_000));
	assert_errno(pcm.state(), "snd_pcm_state", libc::ENOTSUP);
	drop(pcm);
	assert_released();
}

/// A nonblocking playback stream takes what fits, then nothing until the card plays some.
#[test]
fn nonblocking_writes_fill_the_buffer() {
	install();
	let mut config = PlaybackConfig::<u8>::open(c"mock", true).unwrap();
	config.set_channels(1).unwrap();
	config.set_period_size(16, ValueOr::Nearest).unwrap();
	config.set_buffer_size(32).unwrap();
	let mut pcm = config.install().unwrap();
	assert_eq!(pcm.write(&[0; 40]).unwrap(), 32);
	assert_errno(pcm.write(&[0; 40]), "snd_pcm_writei", EAGAIN);
	assert!(!pcm.wait(Some(Duration::ZERO)).unwrap());
	assert!(pcm.wait(None).unwrap());
	assert_eq!(pcm.write(&[0; 40]).unwrap(), 16);
	drop(pcm);
	assert_released();
}
