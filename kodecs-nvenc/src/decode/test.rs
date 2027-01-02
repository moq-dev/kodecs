use super::{
	mock::{API, BOB, Event, Format, WEAVE, decode, driver, panic_in_copy, reset},
	*,
};
use core::ffi::c_int;
use std::panic::AssertUnwindSafe;

use crate::{cuda::mock::Mock, sys::cuviddec::cudaVideoChromaFormat};
use Event::{Display, Sequence};

const H264: Codec = Codec::H264;

fn open(device: &Arc<Mock>, config: &Config) -> Decoder {
	Decoder::with_driver(&API, device.shared(), config).expect("open")
}

fn download(buffer: &cuda::Buffer) -> Result<Vec<u8>, cuda::Error> {
	let mut out = Vec::new();
	buffer.download(&mut out)?;
	Ok(out)
}

/// Give the driver a packet that makes `events`, tagged `timestamp`.
fn feed(decoder: &mut Decoder, timestamp: u64, events: &[Event]) -> Result<(), Error> {
	driver(|driver| driver.packets.push_back(events.to_vec()));
	decoder.decode(&[0, 0, 1, 9], timestamp)
}

/// Every picture ready: its timestamp, size, and luma, checking that its planes are whole.
fn take(decoder: &mut Decoder) -> Vec<(u64, Size, u8)> {
	std::iter::from_fn(|| decoder.receive())
		.map(|picture| {
			let nv12 = download(&picture.buffer).unwrap();
			let (size, luma) = (picture.buffer.size(), nv12[0]);
			let (y, uv) = nv12.split_at((size.width * size.height) as usize);
			assert!(y == vec![luma; y.len()] && uv == vec![!luma; uv.len()]);
			(picture.timestamp, size, luma)
		})
		.collect()
}

/// The driver calls since the last look.
fn calls() -> Vec<&'static str> {
	driver(|driver| std::mem::take(&mut driver.calls))
}

/// Nothing the driver or device handed out is left.
fn assert_released(device: &Mock) {
	driver(|driver| assert!(driver.is_empty()));
	assert_eq!(device.live(), 0);
	let memory = cuda::lock(&device.memory);
	assert_eq!((memory.streams, memory.events.len()), (0, 0));
}

/// Pictures come back in output order, each with its own access unit's timestamp, even ones that
/// repeat, go backwards, or would not fit the parser's signed type.
#[test]
fn pictures_keep_their_own_timestamps() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	feed(&mut decoder, u64::MAX, &[Sequence(format), decode(0, 10), Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(u64::MAX, format.coded, 10)]);
	feed(&mut decoder, 7, &[decode(1, 11)]).unwrap();
	feed(&mut decoder, 7, &[decode(2, 12)]).unwrap();
	assert!(decoder.receive().is_none());
	feed(&mut decoder, 3, &[decode(3, 13), Display(3), Display(2), Display(1)]).unwrap();
	assert_eq!(
		take(&mut decoder),
		[(3, format.coded, 13), (7, format.coded, 12), (7, format.coded, 11)]
	);
	drop(decoder);
	assert_released(&device);
}

/// A field pair fed as two access units is one picture, at the first one's time.
#[test]
fn a_second_field_keeps_the_first_timestamp() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	feed(&mut decoder, 1, &[Sequence(Format::new(64, 32)), decode(0, 10)]).unwrap();
	let second = Event::Decode {
		index: 0,
		luma: 20,
		second_field: true,
	};
	feed(&mut decoder, 2, &[second, Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(1, Size::new(64, 32), 20)]);
}

/// An unpaired second field gets the current access unit's timestamp, even when its surface was
/// used by an earlier sequence or before a flush.
#[test]
fn an_unpaired_second_field_never_keeps_a_stale_timestamp() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	let second = Event::Decode {
		index: 0,
		luma: 20,
		second_field: true,
	};

	feed(&mut decoder, 1, &[Sequence(format), second, Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(1, format.coded, 20)]);

	feed(&mut decoder, 2, &[Sequence(format), decode(0, 30), Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(2, format.coded, 30)]);
	feed(&mut decoder, 3, &[second, Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(3, format.coded, 20)]);

	// Leave an undisplayed slot for each reset to clear.
	feed(&mut decoder, 3, &[decode(0, 30)]).unwrap();
	feed(&mut decoder, 4, &[Sequence(format), second, Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(4, format.coded, 20)]);

	feed(&mut decoder, 5, &[decode(0, 30), decode(1, 40)]).unwrap();
	driver(|driver| driver.packets.push_back(vec![Display(1), Event::End]));
	decoder.flush().unwrap();
	assert_eq!(take(&mut decoder), [(5, format.coded, 40)]);

	feed(&mut decoder, 6, &[second, Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(6, format.coded, 20)]);
	drop(decoder);
	assert_released(&device);
}

/// AV1 can show a picture an earlier access unit decoded, at the later one's time.
#[test]
fn av1_shows_a_picture_at_the_showing_access_unit() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(Codec::Av1));
	let format = Format {
		max: Some(Size::new(64, 32)),
		..Format::new(64, 32)
	};
	feed(
		&mut decoder,
		1,
		&[Sequence(format), decode(0, 1), decode(1, 2), Display(1)],
	)
	.unwrap();
	feed(&mut decoder, 2, &[Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(1, format.coded, 2), (2, format.coded, 1)]);
}

/// A buffered AV1 picture flushed after its access unit keeps its decode-slot timestamp.
#[test]
fn av1_flush_uses_the_decode_slot_timestamp() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(Codec::Av1));
	let format = Format {
		max: Some(Size::new(64, 32)),
		..Format::new(64, 32)
	};
	feed(&mut decoder, 7, &[Sequence(format), decode(0, 9)]).unwrap();
	feed(&mut decoder, 8, &[decode(1, 10)]).unwrap();
	driver(|driver| driver.packets.push_back(vec![Display(0), Event::End]));
	decoder.flush().unwrap();
	assert_eq!(take(&mut decoder), [(7, format.coded, 9)]);
	drop(decoder);
	assert_released(&device);
}

/// The parser outputs a stream's last pictures and announces the next one's format in the same
/// call, so they must be copied out before the decoder changes.
#[test]
fn a_format_change_keeps_the_pictures_before_it() {
	for next in [Format::new(48, 16), Format::new(128, 64)] {
		let device = reset();
		let mut decoder = open(&device, &Config::new(H264));
		let first = Format::new(64, 32);
		feed(&mut decoder, 1, &[Sequence(first), decode(0, 10)]).unwrap();
		feed(
			&mut decoder,
			2,
			&[Display(0), Sequence(next), decode(0, 20), Display(0)],
		)
		.unwrap();
		assert_eq!(take(&mut decoder), [(1, first.coded, 10), (2, next.coded, 20)]);
		drop(decoder);
		assert_released(&device);
	}
}

/// A size within what the decoder was created for only reconfigures it, a larger one or more
/// surfaces replace it, and a repeated header touches nothing.
#[test]
fn a_size_change_reconfigures_when_it_fits() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let picture = |format| [Sequence(format), decode(0, 1), Display(0)];
	let work = |calls: Vec<&'static str>| -> Vec<&'static str> {
		calls
			.into_iter()
			.filter(|call| ["create", "reconfigure", "destroy"].contains(call))
			.collect()
	};
	calls();

	feed(&mut decoder, 0, &picture(Format::new(128, 64))).unwrap();
	assert_eq!(work(calls()), ["create"]);
	feed(&mut decoder, 0, &picture(Format::new(128, 64))).unwrap();
	assert_eq!(work(calls()), [""; 0]);

	let mut small = Format::new(64, 32);
	small.surfaces = 2;
	feed(&mut decoder, 0, &picture(small)).unwrap();
	assert_eq!(work(calls()), ["reconfigure"]);
	driver(|driver| {
		assert_eq!(driver.surfaces, 4, "the parser may use every surface there is");
		let info = driver.reconfigured[0];
		assert_eq!((info.ulWidth, info.ulHeight, info.ulNumDecodeSurfaces), (64, 32, 4));
		assert_eq!((info.display_area.right, info.target_rect.bottom), (64, 32));
	});

	feed(&mut decoder, 0, &picture(Format::new(64, 128))).unwrap();
	assert_eq!(work(calls()), ["destroy", "create"], "taller than the decoder allows");
	feed(
		&mut decoder,
		0,
		&picture(Format {
			surfaces: 9,
			..Format::new(64, 128)
		}),
	)
	.unwrap();
	assert_eq!(work(calls()), ["destroy", "create"]);

	// A driver that will not reconfigure still decodes the new size.
	driver(|driver| driver.fail.push("reconfigure"));
	feed(&mut decoder, 0, &picture(Format::new(48, 16))).unwrap();
	assert_eq!(work(calls()), ["reconfigure", "destroy", "create"]);
	assert_eq!(take(&mut decoder).len(), 6);
	drop(decoder);
	assert_released(&device);
}

/// The decoder has room for the largest picture an AV1 stream declares, unless the GPU does not.
#[test]
fn av1_leaves_room_for_its_declared_maximum() {
	for (max, room) in [(256, 256), (8192, 64)] {
		let device = reset();
		let mut decoder = open(&device, &Config::new(Codec::Av1));
		let format = Format {
			max: Some(Size::new(max, 32)),
			..Format::new(64, 32)
		};
		feed(&mut decoder, 0, &[Sequence(format)]).unwrap();
		driver(|driver| assert_eq!((driver.created[0].ulWidth, driver.created[0].ulMaxWidth), (64, room)));
	}
}

/// Cropping picks the source rectangle, less an odd row or column unless scaling covers it.
#[test]
fn cropping_and_scaling_set_the_output() {
	let format = Format {
		crop: [2, 0, 63, 31],
		..Format::new(64, 32)
	};
	for (scale, right, bottom, output) in [
		(None, 62, 30, Size::new(60, 30)),
		(Some(Size::new(32, 16)), 63, 31, Size::new(32, 16)),
	] {
		let device = reset();
		let config = Config {
			scale,
			..Config::new(H264)
		};
		let mut decoder = open(&device, &config);
		feed(&mut decoder, 0, &[Sequence(format), decode(0, 1), Display(0)]).unwrap();
		assert_eq!(take(&mut decoder), [(0, output, 1)]);
		driver(|driver| {
			let area = driver.created[0].display_area;
			assert_eq!((area.left, area.top, area.right, area.bottom), (2, 0, right, bottom));
		});
	}
}

#[test]
fn deinterlacing_follows_the_stream() {
	for (deinterlace, progressive, mode, process) in [
		(Deinterlace::Auto, true, WEAVE, 1),
		(Deinterlace::Auto, false, BOB, 1),
		(Deinterlace::Off, false, WEAVE, 1),
		// Even a picture marked progressive is processed as fields.
		(Deinterlace::Always, true, BOB, 0),
	] {
		let device = reset();
		let config = Config {
			deinterlace,
			..Config::new(H264)
		};
		let mut decoder = open(&device, &config);
		let format = Format {
			progressive,
			..Format::new(64, 32)
		};
		feed(&mut decoder, 0, &[Sequence(format), decode(0, 1), Display(0)]).unwrap();
		driver(|driver| {
			assert_eq!(driver.created[0].DeinterlaceMode, mode);
			assert_eq!(driver.processed[0].progressive_frame, process);
		});
	}
}

/// What the configuration already rules out is refused before any picture.
#[test]
fn open_refuses_what_cannot_decode() {
	let device = reset();
	let refused = |config: Config| match Decoder::with_driver(&API, device.shared(), &config) {
		Err(Error::Unsupported(reason)) => reason,
		other => panic!("{other:?}"),
	};
	let config = Config::new(H264);
	assert!(
		refused(Config {
			size: Some(Size::new(4098, 32)),
			..config.clone()
		})
		.contains("4098x32")
	);
	// Cropping may hide how large the coded picture is, so only a maximum is certain.
	drop(open(
		&device,
		&Config {
			size: Some(Size::new(16, 2)),
			..config.clone()
		},
	));
	for scale in [Size::new(63, 32), Size::new(1 << 15, 32)] {
		let config = Config {
			scale: Some(scale),
			..config.clone()
		};
		let opened = Decoder::with_driver(&API, device.shared(), &config);
		assert!(matches!(opened, Err(Error::Cuda(cuda::Error::Invalid(_)))));
	}
	assert_released(&device);
}

/// The driver takes its time to answer, so each codec's capabilities are asked for once.
#[test]
fn capabilities_are_asked_for_once() {
	let device = reset();
	for codec in [H264, H264, Codec::H265, H264, Codec::H265] {
		let mut decoder = open(&device, &Config::new(codec));
		feed(&mut decoder, 0, &[Sequence(Format::new(64, 32))]).unwrap();
	}
	driver(|driver| assert_eq!(driver.queries, 2));
}

/// A format this decoder cannot return fails its pictures, naming why each time, until one it can.
#[test]
fn an_unsupported_format_is_refused_until_it_changes() {
	let format = Format::new(64, 32);
	for (bad, why) in [
		(
			Format {
				bit_depth: 10,
				..format
			},
			"10-bit",
		),
		(
			Format {
				chroma: cudaVideoChromaFormat::cudaVideoChromaFormat_444,
				..format
			},
			"Yuv444",
		),
		(
			Format {
				chroma: cudaVideoChromaFormat(9),
				..format
			},
			"chroma format",
		),
		(Format::new(4112, 32), "4112x32"),
		(Format::new(32, 32), "32x32"),
		(
			Format {
				crop: [0, 0, 65, 32],
				..format
			},
			"display area",
		),
		(
			Format {
				crop: [32, 0, 32, 32],
				..format
			},
			"display area",
		),
		(
			Format {
				crop: [0, 0, 1, 32],
				..format
			},
			"display area",
		),
	] {
		let device = reset();
		let mut decoder = open(&device, &Config::new(H264));
		feed(&mut decoder, 0, &[Sequence(format), decode(0, 1), Display(0)]).unwrap();
		for events in [&[Sequence(bad), decode(0, 2)][..], &[]] {
			match feed(&mut decoder, 1, events) {
				Err(Error::Unsupported(reason)) => assert!(reason.contains(why), "{reason}"),
				other => panic!("{why}: {other:?}"),
			}
		}
		feed(&mut decoder, 2, &[Sequence(format), decode(0, 4), Display(0)]).unwrap();
		assert_eq!(take(&mut decoder), [(0, format.coded, 1), (2, format.coded, 4)]);
		// A flush forgets the format with its stream.
		feed(&mut decoder, 1, &[Sequence(bad)]).unwrap_err();
		decoder.flush().unwrap();
		feed(&mut decoder, 1, &[]).unwrap();
		drop(decoder);
		assert_released(&device);
	}
}

/// Any driver failure comes back naming its call, with none of that packet's pictures, and leaves
/// nothing behind. The next keyframe decodes again.
#[test]
fn a_failed_call_drops_the_packet() {
	let packet = [
		Sequence(Format::new(64, 32)),
		decode(0, 1),
		Display(0),
		decode(1, 2),
		Display(1),
	];
	for (call, name) in [
		("parse", "cuvidParseVideoData"),
		("create", "cuvidCreateDecoder"),
		("decode", "cuvidDecodePicture"),
		("map", "cuvidMapVideoFrame"),
	] {
		let device = reset();
		let mut decoder = open(&device, &Config::new(H264));
		driver(|driver| driver.fail.push(call));
		match feed(&mut decoder, 0, &packet) {
			Err(Error::Cuda(cuda::Error::Call { call, .. })) => assert_eq!(call, name),
			other => panic!("{call}: {other:?}"),
		}
		assert!(decoder.receive().is_none());
		// A decoder that failed is not trusted with the next stream, however alike.
		let created = driver(|driver| driver.created.len());
		feed(&mut decoder, 1, &packet).unwrap();
		driver(|driver| assert_eq!(driver.created.len(), created + 1));
		assert_eq!(take(&mut decoder).len(), 2);
		drop(decoder);
		assert_released(&device);
	}
	for call in ["alloc", "create_event", "copy"] {
		let device = reset();
		let mut decoder = open(&device, &Config::new(H264));
		cuda::lock(&device.memory).fail.push(call);
		feed(&mut decoder, 0, &packet).unwrap_err();
		assert!(decoder.receive().is_none());
		feed(&mut decoder, 1, &packet).unwrap();
		assert_eq!(take(&mut decoder).len(), 2);
		drop(decoder);
		assert_released(&device);
	}
}

/// Only a fresh decoder can recover after a queued copy loses its completion signal.
#[test]
fn leaks_the_mapped_decoder_on_a_failed_wait() {
	let device = reset();
	let format = Format::new(64, 32);
	let pool = Pool::new(std::num::NonZeroUsize::MIN, format.coded);
	let mut config = Config::new(H264);
	config.pool = Some(pool.clone());
	let mut decoder = open(&device, &config);
	let packet = [Sequence(format), decode(0, 1), Display(0)];
	cuda::lock(&device.memory).fail.push("synchronize_event");
	feed(&mut decoder, 0, &packet).unwrap();
	let picture = decoder.receive().unwrap();
	assert!(matches!(
		download(&picture.buffer),
		Err(cuda::Error::Call {
			call: "synchronize_event",
			..
		})
	));
	drop(picture);
	assert!(decoder.receive().is_none());
	assert_eq!(pool.idle(), 0);
	let failed = calls();
	assert!(!failed.contains(&"unmap") && !failed.contains(&"destroy"));
	assert_eq!(device.live(), 2, "mapped source and destination");

	// A repeated header can start a fresh decoder immediately, without losing this keyframe.
	feed(&mut decoder, 1, &packet).unwrap();
	assert_eq!(take(&mut decoder), [(1, format.coded, 1)]);
	drop(decoder);
	assert_eq!(pool.idle(), 1);
	drop((pool, config));
	let recovered = calls();
	for call in ["create", "unmap", "destroy"] {
		assert_eq!(recovered.iter().filter(|&&name| name == call).count(), 1, "{call}");
	}
	driver(|driver| assert_eq!(driver.mapped.len(), 1));
	assert_eq!(device.live(), 2, "both sides still live after teardown");
}

/// The caller can be the first to discover that a surface is lost. A different surface and
/// room left in the queue must not let a later decode or display use the damaged decoder.
#[test]
fn leaks_the_decoder_as_soon_as_a_caller_loses_a_surface() {
	for failure in ["synchronize_event", "bind", "unmap"] {
		for next in [decode(1, 3), Display(1)] {
			let device = reset();
			let format = Format::new(64, 32);
			let pool = Pool::new(NonZeroUsize::MIN, format.coded);
			let mut config = Config::new(H264);
			config.pool = Some(pool.clone());
			config.queue_depth = NonZeroUsize::new(3).unwrap();
			let mut decoder = open(&device, &config);
			feed(
				&mut decoder,
				0,
				&[Sequence(format), decode(0, 1), decode(1, 2), Display(0)],
			)
			.unwrap();
			let picture = decoder.receive().unwrap();
			calls();
			match failure {
				"bind" => cuda::lock(&device.memory).fail_bind_after_event = true,
				"unmap" => driver(|driver| driver.fail.push("unmap")),
				_ => cuda::lock(&device.memory).fail.push(failure),
			}
			let result = picture.buffer.address();
			if failure == "synchronize_event" {
				assert!(matches!(
					result,
					Err(cuda::Error::Call {
						call: "synchronize_event",
						..
					})
				));
			} else {
				// Only the unmap failed. The caller's picture finished copying.
				result.unwrap();
			}
			assert_eq!(calls().contains(&"unmap"), failure == "unmap");
			assert!(matches!(
				feed(&mut decoder, 1, &[next]),
				Err(Error::Cuda(cuda::Error::Invalid(_)))
			));
			drop((decoder, picture));
			assert_eq!(pool.idle(), 0);
			assert_eq!(calls(), ["parse", "destroy_parser"]);
			driver(|driver| assert_eq!(driver.mapped.len(), 1));
		}
	}
}

/// A copy the driver took but could not mark the end of may still run, so both ends leak at once.
#[test]
fn leaks_the_mapped_decoder_on_an_unmarked_copy() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let packet = [Sequence(Format::new(64, 32)), decode(0, 1), Display(0)];
	cuda::lock(&device.memory).fail.push("record_event");
	assert!(matches!(
		feed(&mut decoder, 0, &packet),
		Err(Error::Cuda(cuda::Error::Call {
			call: "record_event",
			..
		}))
	));
	assert!(decoder.receive().is_none());
	feed(&mut decoder, 1, &packet).unwrap();
	assert_eq!(take(&mut decoder).len(), 1);
	drop(decoder);
	driver(|driver| assert_eq!((driver.created.len(), driver.mapped.len()), (2, 1)));
	assert_eq!(device.live(), 2, "mapped source and destination");
}

/// A caller's pictures keep neither the decoder they came from nor its surfaces, however many
/// decoders one packet asks for. Each here is too large for the one before.
#[test]
fn held_pictures_keep_no_decoder_alive() {
	for depth in [1, 3] {
		let device = reset();
		let mut config = Config::new(H264);
		config.queue_depth = NonZeroUsize::new(depth).unwrap();
		let mut decoder = open(&device, &config);
		let events: Vec<_> = (1..=12)
			.flat_map(|step| {
				let format = Format {
					// Enough that the packet may display as many pictures.
					surfaces: 12,
					..Format::new(64 * u32::from(step), 32 * u32::from(step))
				};
				[Sequence(format), decode(0, step), Display(0)]
			})
			.collect();
		feed(&mut decoder, 0, &events).unwrap();
		let held: Vec<_> = std::iter::from_fn(|| decoder.receive()).collect();
		assert_eq!(held.len(), 12);
		driver(|driver| assert_eq!((driver.created.len(), driver.peak), (12, (1, 1))));
		for (picture, luma) in held.iter().zip(1..) {
			assert_eq!(download(&picture.buffer).unwrap()[0], luma);
		}
		drop((decoder, held));
		assert_released(&device);
	}
}

/// The queue depth bounds the output surfaces mapped at once, and a decoder has one more.
#[test]
fn held_pictures_map_no_more_than_the_queue() {
	for depth in [1, 3] {
		let device = reset();
		let mut config = Config::new(H264);
		config.queue_depth = NonZeroUsize::new(depth).unwrap();
		let mut decoder = open(&device, &config);
		feed(&mut decoder, 0, &[Sequence(Format::new(64, 32))]).unwrap();
		for luma in 0..8 {
			feed(
				&mut decoder,
				0,
				&[decode((luma % 4).into(), luma), Display((luma % 4).into())],
			)
			.unwrap();
		}
		driver(|driver| {
			assert_eq!(driver.peak, (1, depth));
			assert_eq!(driver.created[0].ulNumOutputSurfaces, ulong(depth as u32 + 1));
		});
		let lumas: Vec<_> = take(&mut decoder).iter().map(|(_, _, luma)| *luma).collect();
		assert_eq!(lumas, [0, 1, 2, 3, 4, 5, 6, 7]);
		drop(decoder);
		assert_released(&device);
	}
	let mut config = Config::new(H264);
	config.queue_depth = NonZeroUsize::new(MAX_QUEUE_DEPTH + 1).unwrap();
	let refused = Decoder::with_driver(&API, reset().shared(), &config);
	assert!(matches!(refused, Err(Error::Cuda(cuda::Error::Invalid(_)))));
}

/// AV1's `show_existing_frame` queues several copies of one surface, and all must be done before the
/// parser decodes into it again, which the driver checks.
#[test]
fn a_reused_surface_waits_for_every_copy_of_it() {
	let device = reset();
	let mut config = Config::new(Codec::Av1);
	config.queue_depth = NonZeroUsize::new(4).unwrap();
	let mut decoder = open(&device, &config);
	let format = Format {
		max: Some(Size::new(64, 32)),
		..Format::new(64, 32)
	};
	feed(&mut decoder, 0, &[Sequence(format), decode(0, 1), Display(0)]).unwrap();
	feed(&mut decoder, 1, &[decode(1, 2), Display(1)]).unwrap();
	for timestamp in 2..4 {
		feed(&mut decoder, timestamp, &[Display(0)]).unwrap();
	}
	driver(|driver| assert_eq!(driver.mapped.len(), 4));
	feed(&mut decoder, 4, &[decode(0, 3)]).unwrap();
	driver(|driver| assert_eq!(driver.mapped.len(), 1, "the other surface's copy need not finish"));
	let shown: Vec<_> = take(&mut decoder).iter().map(|(at, _, luma)| (*at, *luma)).collect();
	assert_eq!(shown, [(0, 1), (1, 2), (2, 1), (3, 1)]);
	drop(decoder);
	assert_released(&device);
}

/// A panic in a callback reaches the caller, not the driver, and the decoder survives it.
#[test]
fn a_panic_never_unwinds_through_the_driver() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let packet = [Sequence(Format::new(64, 32)), decode(0, 1), Display(0)];
	for flush in [false, true] {
		if flush {
			feed(&mut decoder, 1, &[decode(0, 1)]).unwrap();
		}
		panic_in_copy(&device);
		let panic = std::panic::catch_unwind(AssertUnwindSafe(|| match flush {
			false => feed(&mut decoder, 0, &packet),
			true => {
				driver(|driver| driver.packets.push_back(vec![Display(0), Event::End]));
				decoder.flush()
			}
		}))
		.unwrap_err();
		assert_eq!(panic.downcast_ref::<&str>(), Some(&"the copy panicked"));
		assert!(decoder.receive().is_none());
		feed(&mut decoder, 1, &packet).unwrap();
		assert_eq!(take(&mut decoder).len(), 1);
	}
	drop(decoder);
	assert_released(&device);
}

/// A flush returns the held pictures and starts a new parser, keeping the decoder.
#[test]
fn a_flush_starts_new_input() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	for round in 0..2 {
		feed(&mut decoder, round, &[Sequence(format), decode(0, 1)]).unwrap();
		driver(|driver| driver.packets.push_back(vec![Display(0), Event::End]));
		decoder.flush().unwrap();
		assert_eq!(take(&mut decoder), [(round, format.coded, 1)]);
		decoder.flush().unwrap();
		assert!(decoder.receive().is_none());
	}
	let calls = calls();
	let count = |name| calls.iter().filter(|call| **call == name).count();
	assert_eq!(
		(count("create"), count("create_parser"), count("destroy_parser")),
		(1, 5, 4)
	);
	drop(decoder);
	assert_released(&device);
}

/// A failed drain still starts new input, and a parser that cannot be replaced ends the decoder.
#[test]
fn a_failed_flush_recovers_or_ends() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let packet = [Sequence(Format::new(64, 32)), decode(0, 1), Display(0)];
	driver(|driver| driver.fail.push("end"));
	assert!(matches!(decoder.flush(), Err(Error::Cuda(_))));
	feed(&mut decoder, 0, &packet).unwrap();

	driver(|driver| driver.fail.push("create_parser"));
	assert!(matches!(decoder.flush(), Err(Error::Ended(_))));
	assert!(matches!(decoder.flush(), Err(Error::Ended(_))));
	assert!(matches!(feed(&mut decoder, 1, &packet), Err(Error::Ended(_))));
	assert_eq!(take(&mut decoder).len(), 1, "pictures already ready stay");
	drop(decoder);
	assert_released(&device);
}

/// The parser, whose callbacks use the decoder, is destroyed first, and buffers outlive both.
#[test]
fn pictures_outlive_the_decoder() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	feed(
		&mut decoder,
		0,
		&[Sequence(Format::new(64, 32)), decode(0, 5), Display(0)],
	)
	.unwrap();
	let picture = decoder.receive().unwrap();
	calls();
	drop(decoder);
	assert_eq!(calls(), ["destroy_parser", "unmap", "destroy"]);
	std::thread::spawn(move || assert_eq!(download(&picture.buffer).unwrap()[0], 5))
		.join()
		.unwrap();
	assert_released(&device);
}

/// Dropped pictures' buffers are reused, so a stream allocates only as many as it holds at once.
#[test]
fn buffers_are_reused() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	feed(&mut decoder, 0, &[Sequence(Format::new(64, 32))]).unwrap();
	let surfaces = cuda::lock(&device.memory).allocated;
	for luma in 0..5 {
		feed(&mut decoder, 0, &[decode(0, luma), Display(0)]).unwrap();
		assert_eq!(take(&mut decoder)[0].2, luma);
	}
	// Each mapped surface is a mock allocation too.
	assert_eq!(cuda::lock(&device.memory).allocated - surfaces, 5 + 1);
}

#[test]
fn refuses_too_many_decode_surfaces() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let mut format = Format::new(64, 32);
	format.surfaces = 33;
	let error = feed(&mut decoder, 0, &[Sequence(format)]).expect_err("surface count must be bounded");
	assert!(matches!(error, Error::Unsupported(message) if message.contains("above the limit of 32")));
	drop(decoder);
	assert_released(&device);
}

#[test]
fn refuses_out_of_range_curr_pic_idx() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	let error = feed(&mut decoder, 0, &[Sequence(format), decode(4, 1)]).expect_err("CurrPicIdx must be bounded");
	assert!(matches!(error, Error::Unsupported(message) if message.contains("CurrPicIdx 4")));
	drop(decoder);
	assert_released(&device);
}

#[test]
fn av1_refuses_an_out_of_range_display_index_before_mapping() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(Codec::Av1));
	let format = Format::new(64, 32);
	let result = feed(&mut decoder, 0, &[Sequence(format), Display(format.surfaces.into())]);
	assert!(matches!(result, Err(Error::Unsupported(message)) if message.contains("picture_index 4")));
	assert!(!calls().contains(&"map"));
	drop(decoder);
	assert_released(&device);
}

#[test]
fn caps_callbacks_per_parse_call() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	let events = std::iter::once(Sequence(format))
		.chain((0..17).map(|_| decode(0, 1)))
		.collect::<Vec<_>>();
	let error = feed(&mut decoder, 0, &events).expect_err("decode callback burst must be bounded");
	assert!(matches!(error, Error::Unsupported(message) if message.contains("decode callbacks")));
	drop(decoder);
	assert_released(&device);
}

#[test]
fn evicts_cuda_buffers_past_the_free_list_capacity() {
	let device = Mock::new();
	let pool = cuda::Buffers::new(&device.shared(), Size::new(4, 4), 2).unwrap();
	let buffers = (0..4).map(|_| pool.alloc().unwrap()).collect::<Vec<_>>();
	drop(buffers);
	assert_eq!(device.live(), 2, "only the configured free-list capacity is retained");
	drop(pool);
	assert_eq!(device.live(), 0);
}

#[test]
fn caps_display_callbacks_per_parse_call() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	let events = std::iter::once(Sequence(format))
		.chain((0..7).flat_map(|_| [decode(0, 1), Display(0)]))
		.collect::<Vec<_>>();
	let error = feed(&mut decoder, 0, &events).expect_err("display callback burst must be bounded");
	assert!(matches!(error, Error::Unsupported(message) if message.contains("display callbacks")));
	drop(decoder);
	assert_released(&device);
}

#[test]
fn oracle_surfaces() {
	let mut seed = 0x10203040u32;
	for codec in [H264, Codec::H265, Codec::Av1] {
		let device = reset();
		let mut decoder = open(&device, &Config::new(codec));
		let mut format = Format::new(64, 32);
		format.surfaces = 32;
		let mut slots = [None; 32];
		feed(&mut decoder, 0, &[Sequence(format)]).unwrap();
		for step in 0..if cfg!(miri) { 12 } else { 2048 } {
			seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
			let i = (seed >> 16) as usize % slots.len();
			let index = i as i32;
			let time = u64::MAX - u64::from(seed);
			let luma = step as u8;
			match seed >> 27 {
				0 | 1 => {
					if seed & 1 == 0 {
						decoder.flush().unwrap();
					}
					format.coded.width = 64 + (seed % 3) * 2;
					feed(&mut decoder, time, &[Sequence(format)]).unwrap();
					slots.fill(None);
				}
				2..=16 if slots[i].is_some() => {
					let (stamp, pixel) = slots[i].unwrap();
					let expected = if codec == Codec::Av1 {
						time
					} else {
						slots[i] = None;
						stamp
					};
					feed(&mut decoder, time, &[Display(index)]).unwrap();
					assert_eq!(take(&mut decoder), [(expected, Size::new(64, 32), pixel)]);
				}
				_ => {
					let second_field = seed & 1 == 0;
					let first = slots[i].filter(|_| second_field).map(|(stamp, _)| stamp);
					feed(
						&mut decoder,
						time,
						&[Event::Decode {
							index,
							luma,
							second_field,
						}],
					)
					.unwrap();
					slots[i] = Some((first.unwrap_or(time), luma));
				}
			}
		}
		drop(decoder);
		assert_released(&device);
	}
}

#[test]
fn oracle_geometry() {
	use hardware::Geometry;
	let coded = Size::new(32768, 32768);
	for left in [-1, 0, 1, 2, 32766, i32::MAX] {
		for right in [i32::MIN, 0, 1, 2, 3, 32767, 32768, i32::MAX] {
			for scale in [None, Some(Size::new(32, 16))] {
				let crop = [left, 0, right, 17];
				let actual = Geometry::new(coded, crop, scale)
					.ok()
					.map(|g| (i32::from(g.crop.right), g.output()));
				let want = if left >= 0 && right > left && right <= 32767 {
					let width = (right - left) & !1;
					match scale {
						Some(size) => Some((right, size)),
						None if width > 0 => Some((left + width, Size::new(width as u32, 16))),
						None => None,
					}
				} else {
					None
				};
				assert_eq!(actual, want);
			}
		}
	}
}

/// A successful map can still be unusable. Return it to NVDEC before the next decode.
#[test]
fn bad_map_releases_the_surface() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	driver(|d| d.bad_pitch = Some(63));
	assert!(matches!(
		feed(&mut decoder, 1, &[Sequence(format), decode(0, 1), Display(0)]),
		Err(Error::Cuda(cuda::Error::Invalid(_)))
	));
	driver(|d| assert!(d.mapped.is_empty()));
	feed(&mut decoder, 2, &[decode(0, 2), Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(2, format.coded, 2)]);
	drop(decoder);
	assert_released(&device);
}

#[test]
fn av1_never_maps_a_stale_surface() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(Codec::Av1));
	let sequence = Sequence(Format::new(64, 32));
	feed(&mut decoder, 1, &[sequence, decode(0, 1)]).unwrap();
	feed(&mut decoder, 2, &[sequence, Display(0)]).unwrap();
	assert_eq!(take(&mut decoder), [(2, Size::new(64, 32), 1)]);
	calls();
	assert!(matches!(
		feed(&mut decoder, 3, &[Sequence(Format::new(48, 32)), Display(0)]),
		Err(Error::Unsupported(_))
	));
	assert!(!calls().contains(&"map"));
	drop(decoder);
	assert_released(&device);
}

#[test]
fn failed_decode_or_drain_invalidates_stale_pictures() {
	let device = reset();
	let mut decoder = open(&device, &Config::new(Codec::Av1));
	let sequence = Sequence(Format::new(64, 32));
	feed(&mut decoder, 1, &[sequence, decode(0, 1), decode(1, 2)]).unwrap();
	driver(|d| d.fail.push("decode"));
	assert!(matches!(feed(&mut decoder, 2, &[decode(0, 3)]), Err(Error::Cuda(_))));
	assert!(matches!(
		feed(&mut decoder, 3, &[Display(0)]),
		Err(Error::Unsupported(_))
	));
	// A failed decode on surface 0 does not affect surface 1.
	feed(&mut decoder, 4, &[Display(1)]).unwrap();
	cuda::lock(&device.memory).fail.push("bind");
	assert!(matches!(decoder.flush(), Err(Error::Cuda(_))));
	assert!(matches!(
		feed(&mut decoder, 5, &[Display(1)]),
		Err(Error::Unsupported(_))
	));
	assert_eq!(take(&mut decoder), [(4, Size::new(64, 32), 2)]);
	drop(decoder);
	assert_released(&device);
}

/// Steady-state decoding creates events only when a hardware decoder is constructed, recycling
/// them across frames, reconfigurations, flushes, and pooled streams.
#[test]
fn steady_state_decoding_creates_no_events_after_setup() {
	for depth in [1, 2, 4] {
		// Standalone decoder: frames, consumer stream waits, resize, and flush.
		let device = reset();
		let mut config = Config::new(H264);
		config.queue_depth = NonZeroUsize::new(depth).unwrap();
		let mut decoder = open(&device, &config);
		let large = Format::new(128, 64);
		let small = Format::new(64, 32);

		feed(&mut decoder, 0, &[Sequence(large), decode(0, 0), Display(0)]).unwrap();
		assert_eq!(cuda::lock(&device.memory).created_events, depth);
		assert_eq!(cuda::lock(&device.memory).events.len(), depth);

		let mut held = Vec::new();
		for step in 1..32u8 {
			let slot = c_int::from(step % 4);
			feed(&mut decoder, step.into(), &[decode(slot, step), Display(slot)]).unwrap();
			while let Some(picture) = decoder.receive() {
				picture.buffer.wait_stream(cuda::Stream::DEFAULT).unwrap();
				held.push(picture);
				if held.len() > depth {
					let oldest = held.remove(0);
					assert_eq!(download(&oldest.buffer).unwrap()[0], oldest.timestamp as u8);
				}
			}
		}
		// Reconfigure within max size and decode more frames.
		feed(&mut decoder, 40, &[Sequence(small), decode(0, 40), Display(0)]).unwrap();
		assert_eq!(take(&mut decoder).len(), 1);
		for step in 41..56u8 {
			let slot = c_int::from(step % 4);
			feed(&mut decoder, step.into(), &[decode(slot, step), Display(slot)]).unwrap();
			assert_eq!(take(&mut decoder).len(), 1);
		}
		// Flush and start a second stream on the same hardware decoder.
		decoder.flush().unwrap();
		feed(&mut decoder, 60, &[Sequence(small), decode(0, 60), Display(0)]).unwrap();
		assert_eq!(take(&mut decoder).len(), 1);
		for step in 61..70u8 {
			let slot = c_int::from(step % 4);
			feed(&mut decoder, step.into(), &[decode(slot, step), Display(slot)]).unwrap();
			assert_eq!(take(&mut decoder).len(), 1);
		}
		assert_eq!(
			cuda::lock(&device.memory).created_events,
			depth,
			"depth {depth}: steady-state decoding must not allocate events after setup"
		);
		drop(decoder);
		for picture in held {
			assert!(!download(&picture.buffer).unwrap().is_empty());
		}
		assert_released(&device);

		// Pooled decoder: prewarmed events serve multiple streams with zero extra allocations.
		let device = reset();
		let pool = Pool::new(NonZeroUsize::MIN, Size::new(128, 64));
		let mut config = Config::new(H264);
		config.queue_depth = NonZeroUsize::new(depth).unwrap();
		config.pool = Some(pool.clone());
		assert!(pool.prewarm_with(&API, &device.shared(), &config).unwrap());
		assert_eq!(cuda::lock(&device.memory).created_events, depth);
		for round in 0..3 {
			let mut decoder = open(&device, &config);
			let format = if round % 2 == 0 { large } else { small };
			feed(&mut decoder, 0, &[Sequence(format)]).unwrap();
			let mut outliving = Vec::new();
			for step in 1..16u8 {
				let slot = c_int::from(step % 4);
				feed(&mut decoder, step.into(), &[decode(slot, step), Display(slot)]).unwrap();
				while let Some(picture) = decoder.receive() {
					picture.buffer.wait_stream(cuda::Stream::DEFAULT).unwrap();
					outliving.push(picture);
				}
			}
			drop(decoder);
			assert_eq!(pool.idle(), 1);
			for picture in outliving {
				assert_eq!(download(&picture.buffer).unwrap()[0], picture.timestamp as u8);
			}
		}
		assert_eq!(
			cuda::lock(&device.memory).created_events,
			depth,
			"depth {depth}: pooled streams must reuse prewarmed events"
		);
		drop((pool, config));
		assert_released(&device);
	}
}

/// Recoverable copy-out errors before `cuEventRecord` return the event to the pool without leaking
/// slots, surfaces, or events, and without creating new events on recovery.
#[test]
fn recoverable_copy_errors_recycle_events_without_leaking() {
	for depth in [1, 2, 4] {
		let device = reset();
		let mut config = Config::new(H264);
		config.queue_depth = NonZeroUsize::new(depth).unwrap();
		let mut decoder = open(&device, &config);
		let format = Format::new(64, 32);
		feed(&mut decoder, 0, &[Sequence(format), decode(0, 10), Display(0)]).unwrap();
		// Hold every received picture so `buffers.alloc()` never pops a cached buffer when testing `"alloc"`.
		let mut held = vec![decoder.receive().unwrap()];
		assert_eq!(download(&held[0].buffer).unwrap()[0], 10);
		assert_eq!(cuda::lock(&device.memory).created_events, depth);

		// Each of these fails inside `copy_out` before `record_event`.
		for (step, fault) in ["map", "bad_pitch", "alloc", "copy_async"].into_iter().enumerate() {
			match fault {
				"map" => driver(|d| d.fail.push("map")),
				"bad_pitch" => driver(|d| d.bad_pitch = Some(63)),
				other => cuda::lock(&device.memory).fail.push(other),
			}
			let ts = (step as u64) * 2 + 1;
			let err = feed(&mut decoder, ts, &[decode(0, 20 + step as u8), Display(0)]).unwrap_err();
			assert!(matches!(err, Error::Cuda(_)), "{fault}: {err:?}");
			driver(|d| assert!(d.mapped.is_empty(), "{fault}: leaked mapped surface"));
			assert_eq!(cuda::lock(&device.memory).events.len(), depth, "{fault}: leaked event");
			assert_eq!(
				cuda::lock(&device.memory).created_events,
				depth,
				"{fault}: created event"
			);

			// Immediate recovery reuses the existing hardware decoder and pooled events.
			let luma = 50 + step as u8;
			feed(&mut decoder, ts + 1, &[decode(1, luma), Display(1)]).unwrap();
			let recovered = decoder.receive().unwrap();
			assert_eq!(recovered.timestamp, ts + 1);
			assert_eq!(download(&recovered.buffer).unwrap()[0], luma);
			held.push(recovered);
			assert_eq!(cuda::lock(&device.memory).created_events, depth);
		}
		drop((held, decoder));
		assert_released(&device);
	}
}

/// Consumer stream waits (including multiple streams and frames outliving the decoder) never allow
/// an event to be re-recorded before its prior GPU work has synchronized.
#[test]
fn consumer_stream_waits_and_outliving_frames_recycle_events() {
	let device = reset();
	let other = Mock::other();
	let mut config = Config::new(H264);
	config.queue_depth = NonZeroUsize::new(2).unwrap();
	let mut decoder = open(&device, &config);
	let format = Format::new(64, 32);

	feed(&mut decoder, 0, &[Sequence(format), decode(0, 10), Display(0)]).unwrap();
	let p0 = decoder.receive().unwrap();
	// Two consumers order after frame 0's copy from another thread context.
	other.bind().unwrap();
	p0.buffer.wait_stream(cuda::Stream::DEFAULT).unwrap();
	p0.buffer.wait_stream(cuda::Stream::PER_THREAD).unwrap();
	assert_eq!(
		cuda::lock(&device.memory).ordered,
		[cuda::Stream::DEFAULT.addr(), cuda::Stream::PER_THREAD.addr()]
	);

	// Frame 1 uses the second slot; frame 2 must synchronize and recycle frame 0's slot.
	feed(&mut decoder, 1, &[decode(1, 11), Display(1)]).unwrap();
	let p1 = decoder.receive().unwrap();
	p1.buffer.wait_stream(cuda::Stream::DEFAULT).unwrap();

	feed(&mut decoder, 2, &[decode(2, 12), Display(2)]).unwrap();
	let p2 = decoder.receive().unwrap();
	// Frame 0 already completed when frame 2 recycled its slot, so ordering it again is a no-op.
	let ordered_before = cuda::lock(&device.memory).ordered.len();
	p0.buffer.wait_stream(cuda::Stream::DEFAULT).unwrap();
	assert_eq!(cuda::lock(&device.memory).ordered.len(), ordered_before);
	assert_eq!(cuda::lock(&device.memory).created_events, 2);

	// Drop the decoder while p0, p1, p2 are still held, then read them from another thread.
	other.bind().unwrap();
	drop(decoder);
	assert_eq!(cuda::lock(&device.memory).events.len(), 0);
	std::thread::spawn(move || {
		for (picture, luma) in [(p0, 10), (p1, 11), (p2, 12)] {
			picture.buffer.wait_stream(cuda::Stream::DEFAULT).unwrap();
			assert_eq!(download(&picture.buffer).unwrap()[0], luma);
		}
	})
	.join()
	.unwrap();
	assert_released(&device);
}

/// If waiting for an earlier in-flight copy fails during teardown, `drain()` still fences every
/// remaining in-flight copy so later surfaces unmap cleanly instead of dangling.
#[test]
fn leaks_drain_fences_remaining_copies_after_earlier_wait_failure() {
	let device = reset();
	let mut config = Config::new(H264);
	config.queue_depth = NonZeroUsize::new(2).unwrap();
	let mut decoder = open(&device, &config);
	let format = Format::new(64, 32);

	feed(
		&mut decoder,
		0,
		&[Sequence(format), decode(0, 10), Display(0), decode(1, 20), Display(1)],
	)
	.unwrap();
	let p0 = decoder.receive().unwrap();
	let p1 = decoder.receive().unwrap();
	driver(|d| assert_eq!(d.mapped.len(), 2));

	cuda::lock(&device.memory).fail.push("synchronize_event");
	drop(decoder);
	// Frame 0's wait failed and leaked its surface; frame 1 was still fenced and unmapped.
	driver(|d| assert_eq!(d.mapped.len(), 1));
	assert!(download(&p0.buffer).is_err());
	assert_eq!(download(&p1.buffer).unwrap()[0], 20);
	drop((p0, p1));
	assert_eq!(cuda::lock(&device.memory).events.len(), 0);
	driver(|d| assert_eq!(d.mapped.len(), 1));
}

/// Default `queue_depth` is 2 for NVDEC decode and 1 for NVENC encode, and the default decoder
/// still returns each picture immediately from `receive()` without waiting for more input.
#[test]
fn default_queue_depths_and_immediate_decode_receive() {
	use std::num::NonZeroU32;

	use crate::encode;

	for codec in [Codec::H264, Codec::H265, Codec::Av1] {
		assert_eq!(Config::new(codec).queue_depth.get(), 2);
	}
	let rate = encode::Rate::Constant {
		bitrate: NonZeroU32::new(1_000_000).unwrap(),
		buffer: NonZeroU32::new(100_000).unwrap(),
	};
	let fps = encode::Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::MIN);
	for codec in [encode::Codec::H264(encode::Profile::High), encode::Codec::H265] {
		let config = encode::Config::new(codec, Size::new(64, 32), fps, rate, encode::Color::BT709);
		assert_eq!(config.queue_depth.get(), 1);
	}

	let device = reset();
	let mut decoder = open(&device, &Config::new(H264));
	let format = Format::new(64, 32);
	let mut held = Vec::new();

	for step in 0..4u8 {
		let slot = c_int::from(step);
		let luma = 10 + step;
		let events = if step == 0 {
			vec![Sequence(format), decode(slot, luma), Display(slot)]
		} else {
			vec![decode(slot, luma), Display(slot)]
		};
		feed(&mut decoder, step.into(), &events).unwrap();
		// Each picture is returned immediately, before any later packet or flush.
		let picture = decoder
			.receive()
			.expect("default decoder must hand each picture back without waiting for more input");
		assert!(decoder.receive().is_none());
		assert_eq!(picture.timestamp, u64::from(step));
		assert_eq!(picture.buffer.size(), format.coded);
		held.push((picture, luma));
	}
	driver(|d| {
		assert_eq!(d.peak, (1, 2));
		assert_eq!(d.created[0].ulNumOutputSurfaces, ulong(3));
	});
	assert_eq!(cuda::lock(&device.memory).created_events, 2);
	for (picture, luma) in held {
		assert_eq!(download(&picture.buffer).unwrap()[0], luma);
	}
	drop(decoder);
	assert_released(&device);
}
