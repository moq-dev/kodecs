//! Test support, enabled by the `fuzz` feature: the fuzz target body and its seeds.
//!
//! `alsa_pcm` opens, negotiates and drives one PCM stream, and enumerates devices, on the mock driver
//! in `src/mock.rs`, so no libasound or sound card is needed. The input scripts which calls the caller
//! makes and which of the driver's fail, return null, or report a wrong value.
//!
//! The driver checks every object it gets, and that all are freed once. The body checks what each
//! transfer moves, byte for byte.
//!
//! The body lives here rather than in `fuzz/fuzz_targets/` so the tests replay it on stable, and so it
//! can reach the driver. It tracks the crate's internals, so it can change in any release. See
//! `fuzz/README.md` for the workflow.

use crate::{
	Card, Ctl, Direction, Error, Result, ValueOr, card,
	ctl::DeviceIter,
	device_name::HintIter,
	mock::{self, Fault, Written},
	pcm::*,
	poll::Flags,
};
use std::time::Duration;

/// One fuzz target body: it returns how many frames were transferred.
pub type Target = fn(&[u8]) -> usize;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("alsa_pcm", alsa_pcm)];

/// Named inputs for `alsa_pcm`, laid out as `fuzz/README.md` describes.
pub const SEEDS: &[(&str, &[u8])] = &[
	// Two i16 channels: write 10 frames, poll, read the status, and drain.
	("playback", &[0x02, 0, 0, 0, 2, 15, 0, 20, 3, 4, 2, 0, 9]),
	// The same as nonblocking f32 capture, with a partial frame.
	("capture", &[0x1e, 0, 0, 0, 2, 15, 0, 20, 0, 21, 3, 1, 4, 4]),
	// Devices, cards and hints, then a default configuration.
	("enumerate", &[0x20, 0, 0, 15, 0, 3]),
	// Every negotiation step, software parameters, and each state change.
	(
		"states",
		&[
			0x04, 0, 0, 1, 2, 2, 100, 3, 40, 4, 40, 5, 9, 6, 10, 7, 4, 8, 4, 9, 200, 10, 200, 11, 40, 12, 13, 14, 7,
			15, 5, 3, 8, 6, 1, 6, 0, 7, 8, 9, 10, 11, 0, 12, 13,
		],
	),
	// An underrun in the middle of a write, then a recovery and a write that is cut short.
	("underrun", &[0x02, 0, 0, 15, 14, 1, 0, 0, 40, 0, 40, 14, 1, 30, 0, 40]),
	// `snd_pcm_hw_params_malloc` succeeds without allocating.
	("null", &[0x02, 2, 5, 15]),
	// The installed format is not the one asked for.
	("layout", &[0x02, 8, 7, 15]),
];

/// The rest of an input, a byte at a time. Past its end every byte is zero.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
	fn next(&mut self) -> Option<u8> {
		let (&byte, rest) = self.0.split_first()?;
		self.0 = rest;
		Some(byte)
	}

	fn byte(&mut self) -> u8 {
		self.next().unwrap_or(0)
	}

	/// Arm the driver call this many calls ahead, or none for zero.
	fn fault(&mut self) {
		let (nth, kind) = (self.byte(), self.byte());
		let fault = match kind & 7 {
			0 => Fault::Errno(libc::EPIPE),
			1 => Fault::Errno(libc::ESTRPIPE),
			2 => Fault::Errno(libc::EINTR),
			3 => Fault::Errno(libc::EAGAIN),
			4 => Fault::Errno(libc::ENOMEM),
			5 => Fault::Null,
			6 => Fault::Value((kind >> 3).into()),
			_ if kind >> 3 == 0 => Fault::Value(1_000),
			_ => Fault::Value(-2),
		};
		if let Some(nth) = nth.checked_sub(1) {
			mock::fail_nth(nth.into(), fault);
		}
	}

	fn near(&mut self) -> ValueOr {
		match self.byte() % 3 {
			0 => ValueOr::Nearest,
			1 => ValueOr::Less,
			_ => ValueOr::Greater,
		}
	}
}

/// Every error carries a positive errno.
fn check<T>(result: Result<T>) -> Option<T> {
	match result {
		Ok(value) => Some(value),
		Err(Error::Alsa(_, errno)) if errno > 0 => None,
		Err(error) => panic!("{error:?}"),
	}
}

/// One stream's life on the mock driver. Returns the frames transferred.
pub fn alsa_pcm(data: &[u8]) -> usize {
	mock::install();
	let mut bytes = Bytes(data);
	let mode = bytes.byte();
	bytes.fault();
	if mode & 0x20 != 0 {
		enumerate();
	}
	let run = match mode & 7 {
		0 => session::<i8>,
		1 => session::<u8>,
		2 => session::<i16>,
		3 => session::<u16>,
		4 => session::<i32>,
		5 => session::<u32>,
		6 => session::<f32>,
		_ => session::<f64>,
	};
	let frames = run(&mut bytes, mode & 8 != 0, mode & 0x10 != 0).unwrap_or(0);
	mock::assert_released();
	frames
}

fn enumerate() {
	for card in card::Iter::new() {
		if let Some(card) = check(card) {
			check(card.get_name());
			check(card.get_longname());
		}
	}
	check(Card::from_name(c"Mock"));
	if let Some(ctl) = check(Ctl::open(c"hw:0", false)) {
		for device in DeviceIter::new(&ctl) {
			let Some(device) = check(device) else { continue };
			for direction in [Direction::Playback, Direction::Capture] {
				if let Some(info) = check(ctl.pcm_info(device, 0, direction)) {
					check(info.get_id());
					check(info.get_name());
					check(info.get_subdevice_name());
					check(info.get_stream());
				}
			}
		}
	}
	if let Some(hints) = check(HintIter::new(None, c"pcm")) {
		assert!(hints.count() <= 3);
	}
}

fn session<S: IoFormat + Default>(bytes: &mut Bytes<'_>, capture: bool, nonblock: bool) -> Option<usize> {
	if capture {
		let config = check(check(CaptureBuilder::open(c"mock", nonblock))?.select_format::<S>())?;
		let mut position = 0;
		drive(bytes, config, |pcm, samples| {
			let result = pcm.read(samples);
			// The driver wrote the frames it reported, and nothing past them.
			let frame = pcm.channels() as usize * size_of::<S>();
			let (read, rest) = raw(samples).split_at(result.as_ref().map_or(0, |frames| frames * frame));
			for &byte in read {
				assert_eq!(byte, mock::recorded(position));
				position += 1;
			}
			assert!(rest.iter().all(|&byte| byte == FILL));
			result
		})
	} else {
		let config = check(check(PlaybackBuilder::open(c"mock", nonblock))?.select_format::<S>())?;
		drive(bytes, config, |pcm, samples| {
			for (index, byte) in raw(samples).iter_mut().enumerate() {
				*byte = index as u8;
			}
			let result = pcm.write(samples);
			// The driver read the frames it reported, from the start of the slice.
			let frame = pcm.channels() as usize * size_of::<S>();
			let mut expected = Written::default();
			expected.push(&raw(samples)[..result.as_ref().map_or(0, |frames| frames * frame)]);
			assert_eq!(mock::take_written(), expected);
			result
		})
	}
}

/// What a capture buffer holds before a read. The driver writes no such byte.
const FILL: u8 = 0xff;

/// The bytes of samples, any of which is a valid sample.
fn raw<S: IoFormat>(samples: &mut [S]) -> &mut [u8] {
	// SAFETY: every `IoFormat` is a primitive number, so it has no padding or invalid values.
	unsafe { std::slice::from_raw_parts_mut(samples.as_mut_ptr().cast(), size_of_val(samples)) }
}

/// Negotiate `config` until the input installs it, then run the rest of the input on the stream.
fn drive<D, S: IoFormat + Default>(
	bytes: &mut Bytes<'_>,
	mut config: Config<D, S>,
	mut transfer: impl FnMut(&mut Stream<D, S>, &mut [S]) -> Result<usize>,
) -> Option<usize> {
	loop {
		match bytes.next()? & 15 {
			0 => drop(check(config.set_channels(bytes.byte().into()))),
			1 => drop(check(config.set_channels_near(bytes.byte().into()))),
			2 => {
				let rate = u32::from(bytes.byte()) * 480;
				check(config.test_rate(rate));
				check(config.set_rate_near(rate, bytes.near()));
			}
			3 => drop(check(config.set_period_size(bytes.byte().into(), ValueOr::Nearest))),
			4 => drop(check(
				config.set_period_size_near(bytes.byte().into(), ValueOr::Nearest),
			)),
			5 => drop(check(
				config.set_period_time_near(u32::from(bytes.byte()) * 100, ValueOr::Nearest),
			)),
			6 => drop(check(
				config.set_buffer_time_near(u32::from(bytes.byte()) * 1_000, ValueOr::Nearest),
			)),
			7 => drop(check(config.set_periods(bytes.byte().into(), ValueOr::Nearest))),
			8 => drop(check(config.set_periods_near(bytes.byte().into(), ValueOr::Nearest))),
			9 => drop(check(config.set_buffer_size(bytes.byte().into()))),
			10 => drop(check(config.set_buffer_size_near(bytes.byte().into()))),
			11 => drop(check(config.set_rate(u32::from(bytes.byte()) * 480, ValueOr::Nearest))),
			12 => {
				check(config.channels_bounds());
				check(config.rate_bounds());
				check(config.get_period_size_min());
				check(config.get_period_size_max());
				check(config.get_buffer_size_min());
				check(config.get_buffer_size_max());
			}
			13 => {
				check(config.get_channels());
				check(config.get_rate());
				check(config.get_period_size());
				check(config.get_period_time());
				check(config.get_buffer_size());
			}
			14 => bytes.fault(),
			_ => break,
		}
	}
	let mut pcm = check(config.install())?;
	let mut total = 0;
	while let Some(op) = bytes.next() {
		match op & 15 {
			0 => {
				let mut samples = vec![S::default(); bytes.byte().into()];
				raw(&mut samples).fill(FILL);
				let whole = samples.len().is_multiple_of(pcm.channels() as usize);
				match transfer(&mut pcm, &mut samples) {
					Ok(frames) => {
						assert!(whole && frames <= samples.len() / pcm.channels() as usize);
						total += frames;
					}
					Err(Error::Alsa("partial PCM frame", libc::EINVAL)) => assert!(!whole),
					Err(error) => drop(check(pcm.recover(error, true))),
				}
			}
			1 => drop(check(pcm.recover(Error::Alsa("fuzz", libc::EPIPE), true))),
			2 => {
				let clock = AudioTstampType::all()[usize::from(bytes.byte()) % AudioTstampType::all().len()];
				let status = StatusBuilder::new().audio_htstamp_config(clock, true).build(&pcm);
				if let Some(status) = check(status) {
					check(status.get_state());
					assert_eq!(status.get_audio_htstamp().tv_sec, clock as i64);
				}
			}
			3 | 4 => {
				let events = bytes.byte();
				if let Some(mut fds) = check(pcm.poll_fds()) {
					fds.as_mut_slice()[0].revents = events.into();
					// A lying count can still match, with one descriptor of the driver's two.
					if fds.as_mut_slice().len() == 2
						&& let Some(flags) = check(fds.revents())
					{
						assert_eq!(flags, Flags::from_bits_retain(events.into()));
					}
				}
			}
			5 => {
				let frames = bytes.byte().into();
				check(pcm.configure_sw(|sw| {
					sw.set_avail_min(frames)?;
					sw.set_start_threshold(frames)?;
					assert_eq!(sw.get_avail_min()?, frames);
					sw.set_tstamp_type(TstampType::MonotonicRaw)?;
					sw.get_tstamp_type().map(drop)
				}));
			}
			6 => drop(check(pcm.pause(bytes.byte() & 1 != 0))),
			7 => drop(check(pcm.start())),
			8 => {
				check(pcm.avail());
				check(pcm.avail_update());
				check(pcm.avail_delay());
				check(pcm.delay());
			}
			9 => drop(check(pcm.drain())),
			10 => drop(check(pcm.prepare())),
			11 => drop(check(pcm.wait(Some(Duration::from_millis(bytes.byte().into()))))),
			12 => {
				if let Some(info) = check(pcm.info()) {
					check(info.get_id());
					check(info.get_stream());
				}
			}
			13 => {
				check(pcm.reset());
				check(pcm.abort());
				check(pcm.resume());
			}
			14 => bytes.fault(),
			_ => {
				check(pcm.state());
				check(pcm.get_params());
			}
		}
	}
	Some(total)
}

#[cfg(test)]
mod test;
