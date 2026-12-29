//! Independent wire fixtures for the streaming API. The sample cases follow
//! moq-mux's fmp4/sample.rs, including fieldless runs and conflicting ranges.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "shared file builders also serve the index tests")]
mod common;
use common::{Rng, Track, boxed, moov, words};
use kodecs_mp4::{
	Defaults, Error, FourCC, Fragment, Result,
	fmp4::{Demux, Event, Input, Limits, Mux, Run, RunFlags, Sample},
};

fn decode(data: &[u8], width: usize) -> Result<Vec<(Sample, Vec<u8>)>> {
	let mut reader = Demux::new();
	let mut samples = Vec::new();
	let mut current = None;
	let mut payload: Vec<u8> = Vec::new();
	for chunk in data.chunks(width) {
		reader.push(chunk, |event| match event {
			Event::Start(sample) => assert!(current.replace(sample).is_none()),
			Event::Data(bytes) => {
				assert!(current.is_some() && !bytes.is_empty());
				assert!(chunk.as_ptr_range().contains(&bytes.as_ptr()));
				payload.extend(bytes);
			}
			Event::End => {
				let sample = current.take().unwrap();
				assert_eq!(payload.len(), sample.size as usize);
				samples.push((sample, std::mem::take(&mut payload)));
			}
			_ => {}
		})?;
	}
	reader.finish()?;
	assert!(current.is_none());
	Ok(samples)
}

// Physical order alternates tracks, whereas the moof lists audio first.
// Video has two runs and a first-sample override. Its size, duration and
// remaining flags all come from trex. Audio overrides the same three in tfhd.
fn interleaved(offsets: [i32; 3]) -> Vec<u8> {
	let audio = Track {
		id: 2,
		..Track::audio(0)
	};
	let mut out = moov(
		1000,
		&[Track::video(0), audio],
		&[[1, 1, 10, 2, 0x01010000], [2, 1, 10, 2, 30]],
	);
	let make = |base: i32| {
		let [first, middle, last] = offsets.map(|offset| base.wrapping_add(offset).cast_unsigned());
		let time = boxed(b"tfdt", &words(&[0, 100]));
		let audio = [
			boxed(b"tfhd", &words(&[0x20038, 2, 11, 3, 31])),
			time.clone(),
			boxed(b"trun", &words(&[1, 1, middle])),
		]
		.concat();
		let video = [
			boxed(b"tfhd", &words(&[0x20000, 1])),
			time,
			boxed(b"trun", &words(&[5, 2, first, 0x02000000])),
			boxed(b"trun", &words(&[1, 1, last])),
		]
		.concat();
		boxed(
			b"moof",
			&[
				boxed(b"mfhd", &words(&[0, 7])),
				boxed(b"traf", &audio),
				boxed(b"traf", &video),
			]
			.concat(),
		)
	};
	out.extend(make(i32::try_from(make(0).len() + 8).unwrap()));
	out.extend(boxed(b"mdat", b"abcd123ef"));
	out
}

#[test]
fn disjoint_runs_in_wire_order() {
	let data = interleaved([0, 4, 7]);
	for width in [1, 7, 16, 97, data.len()] {
		let samples = decode(&data, width).unwrap();
		let got: Vec<_> = samples
			.iter()
			.map(|(s, p)| (s.id, s.dts, s.duration, s.flags, s.sync, p.as_slice()))
			.collect();
		assert_eq!(
			got,
			[
				(1, 100, Some(10), 0x02000000, true, b"ab".as_slice()),
				(1, 110, Some(10), 0x01010000, false, b"cd"),
				(2, 100, Some(11), 31, true, b"123"),
				(1, 120, Some(10), 0x01010000, false, b"ef")
			]
		);
	}
	for offsets in [
		[0, 3, 7],
		[0, 5, 7],
		[0, 4, 2],
		[0, 4, 8],
		[-1, 4, 7],
		[0, i32::MAX, 7],
		[0, i32::MIN, 7],
	] {
		let mut reader = Demux::new();
		let mut started = false;
		assert!(
			reader
				.push(&interleaved(offsets), |event| started |=
					matches!(event, Event::Start(_)))
				.is_err(),
			"{offsets:?}"
		);
		assert!(!started);
	}
	let mut limited = Demux::with_limits(Limits {
		metadata: data.len(),
		samples: 3,
		media: 9,
	});
	assert_eq!(limited.push(&data, |_| {}), Err(Error::TooManyFragmentSamples(4)));
}

#[test]
fn absolute_base_offsets_follow_the_stream_position() {
	fn fragment(base: u64, offset: i32) -> Vec<u8> {
		let tfhd = boxed(
			b"tfhd",
			&words(&[
				0x19, // base-data-offset, default duration and size
				1,
				(base >> 32) as u32,
				base as u32,
				1,
				3,
			]),
		);
		let tfdt = boxed(b"tfdt", &words(&[0x01000000, 0, 0]));
		let trun = boxed(b"trun", &words(&[1, 1, offset as u32]));
		let traf = boxed(b"traf", &[tfhd, tfdt, trun].concat());
		boxed(b"moof", &[boxed(b"mfhd", &words(&[0, 1])), traf].concat())
	}

	let prefix = boxed(b"free", b"prefix");
	let first = fragment(prefix.len() as u64, 0);
	let data_start = prefix.len() + first.len() + 8;
	let moof = fragment(prefix.len() as u64, i32::try_from(data_start - prefix.len()).unwrap());
	let bytes = [prefix, moof, boxed(b"mdat", b"abc")].concat();
	let samples = decode(&bytes, usize::MAX).unwrap();
	assert_eq!(standalone(&bytes), Err(Error::AbsoluteBaseDataOffset));
	assert_eq!(samples.len(), 1);
	assert_eq!(samples[0].1, b"abc");
}

#[test]
fn explicit_base_offsets_apply_without_a_run_offset() {
	fn fragment(base: u64) -> Vec<u8> {
		let tfhd = boxed(b"tfhd", &words(&[0x11, 1, (base >> 32) as u32, base as u32, 3]));
		let tfdt = boxed(b"tfdt", &words(&[0x01000000, 0, 0]));
		let trun = boxed(b"trun", &words(&[0, 1]));
		boxed(
			b"moof",
			&[
				boxed(b"mfhd", &words(&[0, 1])),
				boxed(b"traf", &[tfhd, tfdt, trun].concat()),
			]
			.concat(),
		)
	}

	let prefix = boxed(b"free", b"prefix");
	let first = fragment(0);
	let base = (prefix.len() + first.len() + 8 + 1) as u64;
	let bytes = [prefix, fragment(base), boxed(b"mdat", b"0abc")].concat();
	let samples = decode(&bytes, usize::MAX).unwrap();
	assert_eq!(samples.len(), 1);
	assert_eq!(samples[0].1, b"abc");
}

fn implicit_base_fragment(samples: &[u32]) -> Vec<u8> {
	let tfhd = boxed(b"tfhd", &words(&[0x10, 1, 3]));
	let tfdt = boxed(b"tfdt", &words(&[0x01000000, 0, 0]));
	let trun = |offset: i32| {
		let mut body = words(&[0x201, samples.len() as u32, offset as u32]);
		body.extend(samples.iter().flat_map(|size| size.to_be_bytes()));
		boxed(b"trun", &body)
	};
	let traf = |offset: i32| boxed(b"traf", &[tfhd.clone(), tfdt.clone(), trun(offset)].concat());
	let make = |offset: i32| boxed(b"moof", &[boxed(b"mfhd", &words(&[0, 1])), traf(offset)].concat());
	let first = make(0);
	let offset = i32::try_from(first.len() + 8).unwrap();
	[
		make(offset),
		boxed(b"mdat", &vec![b'x'; samples.iter().sum::<u32>() as usize]),
	]
	.concat()
}

fn trex_only_fragment(count: u32) -> Vec<u8> {
	let tfhd = boxed(b"tfhd", &words(&[0x20000, 1]));
	let tfdt = boxed(b"tfdt", &words(&[0x01000000, 0, 0]));
	let trun = |offset: i32| boxed(b"trun", &words(&[1, count, offset as u32]));
	let make = |offset: i32| {
		boxed(
			b"moof",
			&[
				boxed(b"mfhd", &words(&[0, 1])),
				boxed(b"traf", &[tfhd.clone(), tfdt.clone(), trun(offset)].concat()),
			]
			.concat(),
		)
	};
	let first = make(0);
	let offset = i32::try_from(first.len() + 8).unwrap();
	[make(offset), boxed(b"mdat", &vec![b'x'; count as usize * 3])].concat()
}

#[test]
fn tfhd_without_a_base_uses_the_moof_for_data_offsets() {
	let samples = decode(&implicit_base_fragment(&[3]), usize::MAX).unwrap();
	assert_eq!(samples.len(), 1);
	assert_eq!(samples[0].1, b"xxx");
}

#[test]
fn durationless_and_zero_sized_samples_are_bounded() {
	let durationless = decode(&implicit_base_fragment(&[3, 3]), usize::MAX).unwrap();
	assert_eq!(
		durationless
			.iter()
			.map(|(sample, _)| sample.duration)
			.collect::<Vec<_>>(),
		[None, None]
	);

	let empty = decode(&implicit_base_fragment(&[0, 3]), usize::MAX).unwrap();
	assert_eq!(empty.len(), 1);
	assert_eq!(empty[0].1, b"xxx");

	let mut reader = Demux::new();
	reader
		.set_defaults(Defaults {
			id: 1,
			description: None,
			duration: Some(1),
			size: Some(3),
			flags: None,
		})
		.unwrap();
	let mut payload: Vec<u8> = Vec::new();
	reader
		.push(&trex_only_fragment(2), |event| {
			if let Event::Data(bytes) = event {
				payload.extend(bytes);
			}
		})
		.unwrap();
	reader.finish().unwrap();
	assert_eq!(payload, b"xxxxxx");
}

#[test]
fn demux_preserves_open_gop_leading_pictures() {
	let track = Track::video(5)
		.keyframes(&[1, 3])
		.compositions(1, &[0, 0, 200, -100, -100])
		.edits(&[(400, 0)]);
	let mut bytes = moov(1000, &[track], &[[1, 1, 100, 10, 0]]);
	let payloads = vec![vec![0; 10]; 5];
	let compositions = [0, 0, 200, -100, -100];
	let flags = [0, 0x01010000, 0, 0x01010000, 0x01010000];
	let rows: Vec<_> = payloads
		.iter()
		.zip(compositions)
		.map(|(data, composition)| Input::new(data, 100, composition))
		.collect();
	Mux::new(Limits {
		metadata: 4096,
		samples: 5,
		media: 50,
	})
	.fragment(Run::new(1, 1, 0, RunFlags::PerSample(&flags)), &rows, |part| {
		bytes.extend(part)
	})
	.unwrap();

	let mut reader = Demux::new();
	let mut samples = Vec::new();
	reader
		.push(&bytes, |event| {
			if let Event::Start(sample) = event {
				samples.push((sample.dts, sample.pts, sample.presentation, sample.sync));
			}
		})
		.unwrap();
	reader.finish().unwrap();
	assert_eq!(
		samples,
		[
			(0, 0, Some(0), true),
			(100, 100, Some(100), false),
			(200, 400, Some(400), true),
			(300, 200, Some(200), false),
			(400, 300, Some(300), false),
		]
	);
}

#[test]
fn ignored_tracks_still_advance_the_media_cursor() {
	let meta = Track {
		id: 2,
		handler: *b"meta",
		..Track::audio(0)
	};
	let mut out = moov(
		1000,
		&[Track::video(0), meta.clone()],
		&[[1, 1, 1, 3, 0], [2, 1, 1, 3, 0]],
	);
	let traf = |id: u32, offset: i32| {
		boxed(
			b"traf",
			&[
				boxed(b"tfhd", &words(&[0x20000, id])),
				boxed(b"tfdt", &words(&[0x01000000, 0, 0])),
				boxed(b"trun", &words(&[1, 1, offset as u32])),
			]
			.concat(),
		)
	};
	let make = |first: i32, second: i32| {
		boxed(
			b"moof",
			&[boxed(b"mfhd", &words(&[0, 1])), traf(1, first), traf(2, second)].concat(),
		)
	};
	let first = make(0, 0);
	let data = i32::try_from(first.len() + 8).unwrap();
	out.extend([make(data, data + 3), boxed(b"mdat", b"abcXYZ")].concat());
	let mut limited = Demux::with_limits(Limits {
		metadata: out.len(),
		samples: 1,
		media: 6,
	});
	assert_eq!(limited.push(&out, |_| {}), Err(Error::TooManyFragmentSamples(2)));
	let samples = decode(&out, usize::MAX).unwrap();
	assert_eq!(samples.len(), 1);
	assert_eq!(samples[0].1, b"abc");

	let make_no_metadata = |offset: i32| {
		boxed(
			b"moof",
			&[
				boxed(b"mfhd", &words(&[0, 1])),
				boxed(b"traf", &boxed(b"tfhd", &words(&[0, 2]))),
				boxed(
					b"traf",
					&[
						boxed(b"tfhd", &words(&[0, 1])),
						boxed(b"tfdt", &words(&[0x01000000, 0, 0])),
						boxed(b"trun", &words(&[1, 1, offset as u32])),
					]
					.concat(),
				),
			]
			.concat(),
		)
	};
	let first = make_no_metadata(0);
	let offset = i32::try_from(first.len() + 8).unwrap();
	let no_metadata = make_no_metadata(offset);
	let bytes = [
		moov(1000, &[Track::video(0), meta], &[[1, 1, 1, 3, 0], [2, 1, 1, 3, 0]]),
		no_metadata,
		boxed(b"mdat", b"abc"),
	]
	.concat();
	let samples = decode(&bytes, usize::MAX).unwrap();
	assert_eq!(samples.len(), 1);
	assert_eq!(samples[0].1, b"abc");
}

#[test]
fn implicit_bases_chain_supported_tracks_and_tfhd_selects_description() {
	let mut video = Track::video(0);
	video.entries.push(video.entries[0].clone());
	let audio = Track {
		id: 2,
		..Track::audio(0)
	};
	let mut init = moov(1000, &[video, audio], &[[1, 1, 1, 3, 0], [2, 1, 1, 3, 0]]);
	let traf = |id: u32, description: Option<u32>| {
		let flags = description.map_or(0, |_| 2);
		let mut tfhd = words(&[flags, id]);
		if let Some(description) = description {
			tfhd.extend(description.to_be_bytes());
		}
		boxed(
			b"traf",
			&[
				boxed(b"tfhd", &tfhd),
				boxed(b"tfdt", &words(&[0x01000000, 0, 0])),
				boxed(b"trun", &words(&[0, 1])),
			]
			.concat(),
		)
	};
	let moof = boxed(
		b"moof",
		&[boxed(b"mfhd", &words(&[0, 1])), traf(1, Some(2)), traf(2, None)].concat(),
	);
	init.extend([moof, boxed(b"mdat", b"abcXYZ")].concat());
	let mut reader = Demux::new();
	let mut samples = Vec::new();
	reader
		.push(&init, |event| {
			if let Event::Start(sample) = event {
				samples.push((sample.id, sample.description));
			}
		})
		.unwrap();
	reader.finish().unwrap();
	assert_eq!(samples, [(1, 2), (2, 1)]);
}

#[test]
fn all_optionals_have_uniform_presence_and_durationless_runs_are_allowed() {
	let mux = Mux::new(Limits {
		metadata: 1024,
		samples: 2,
		media: 2,
	});
	let row = Input::new(b"x", 1, 0);
	let mut run = Run::new(1, 2, 3, RunFlags::Inherited);
	run.defaults.size = Some(1);
	run.defaults.duration = Some(2);
	for bad in [
		Input { duration: None, ..row },
		Input {
			composition: None,
			..row
		},
		Input {
			composition: Some(-4),
			..row
		},
		Input {
			duration: Some(0),
			..row
		},
	] {
		assert!(mux.fragment(run, &[bad, row], |_| panic!("partial output")).is_err());
	}
	let unknown = Input { duration: None, ..row };
	assert!(
		mux.fragment(Run::new(1, 3, 3, RunFlags::Inherited), &[unknown, unknown], |_| {})
			.is_ok()
	);
	let mut bytes = Vec::new();
	let next = mux
		.fragment(
			run,
			&[
				row,
				Input {
					duration: Some(0),
					..row
				},
			],
			|part| bytes.extend(part),
		)
		.unwrap();
	assert_eq!(next, 4);
	let rows = decode(&bytes, 1).unwrap();
	assert_eq!((rows[0].0.duration, rows[1].0.duration), (Some(1), None));
	for end in 1..bytes.len() {
		assert!(decode(&bytes[..end], usize::MAX).is_err(), "{end}");
	}
	let at = bytes.windows(4).position(|w| w == b"mdat").unwrap() - 4;
	bytes[at..at + 4].fill(0);
	assert_eq!(decode(&bytes, 3).unwrap(), rows);
	assert!(decode(&bytes[..bytes.len() - 1], 1).is_err());
}

#[test]
fn seeded_fragment_roundtrips_match_decode_and_presentation_clocks() {
	for seed in 1..=256 {
		let mut rng = Rng(seed);
		let count = rng.below(31) + 1;
		let mut dts = (1u64 << 32) + u64::from(rng.below(1000));
		let base = dts;
		let inherited_flags = rng.one_in(2);
		let mut column = Vec::new();
		let payloads: Vec<_> = (0..count).map(|i| vec![i as u8; 1 + rng.below(40) as usize]).collect();
		let mut rows = Vec::new();
		let mut expected = Vec::new();
		for (i, payload) in payloads.iter().enumerate() {
			let duration = rng.below(90_000) + 1;
			let flags = if inherited_flags {
				if i == 0 { 0x02000000 } else { 0x01000000 }
			} else {
				rng.below(u32::MAX)
			};
			let offset = i64::from(rng.below(90_000)) - 45_000;
			rows.push(Input::new(payload, duration, offset));
			column.push(flags);
			expected.push((dts, dts.checked_add_signed(offset).unwrap(), duration, flags, payload));
			dts += u64::from(duration);
		}
		let flags = if inherited_flags {
			RunFlags::First(0x02000000)
		} else {
			RunFlags::PerSample(&column)
		};
		let mut run = Run::new(7, seed as u32, base, flags);
		run.defaults.flags = Some(0x01000000);
		let mut out = Vec::new();
		let mux = Mux::new(Limits {
			metadata: 1024,
			samples: count.into(),
			media: payloads.iter().map(|p| p.len() as u64).sum(),
		});
		let mut slices = 0;
		let end = mux
			.fragment(run, &rows, |part| {
				if slices > 0 {
					assert!(std::ptr::eq(part, payloads[slices - 1].as_slice()));
				}
				slices += 1;
				out.extend(part);
			})
			.unwrap();
		assert_eq!(slices, rows.len() + 1);
		assert_eq!(end, dts);
		assert_eq!(Fragment::parse(&out).unwrap().sequence, run.sequence);
		let got = decode(&out, 1 + rng.below(100) as usize).unwrap();
		assert_eq!(got.len(), expected.len());
		for ((s, p), (dts, pts, ticks, flags, data)) in got.iter().zip(expected) {
			assert_eq!(
				(s.id, s.dts, s.pts, s.duration, s.flags, p),
				(7, dts, pts, Some(ticks), flags, data)
			);
			assert_eq!(s.sync, flags & 0x01010000 == 0);
		}
	}
}

#[test]
fn cmaf_packager_initializations() {
	// Distinct synthetic initialization segments from parity/mux/inits.
	let cases: &[(&str, &[u8])] = &[
		("bento-aac", include_bytes!("data/cmaf/bento-aac.mp4")),
		("bento-ac3", include_bytes!("data/cmaf/bento-ac3.mp4")),
		("bento-av1", include_bytes!("data/cmaf/bento-av1.mp4")),
		("bento-eac3", include_bytes!("data/cmaf/bento-eac3.mp4")),
		("bento-flac", include_bytes!("data/cmaf/bento-flac.mp4")),
		("bento-h264", include_bytes!("data/cmaf/bento-h264.mp4")),
		("bento-hevc", include_bytes!("data/cmaf/bento-hevc.mp4")),
		("bento-opus", include_bytes!("data/cmaf/bento-opus.mp4")),
		("bento-vp9", include_bytes!("data/cmaf/bento-vp9.mp4")),
		("ffmpeg-aac", include_bytes!("data/cmaf/ffmpeg-aac.mp4")),
		("ffmpeg-ac3", include_bytes!("data/cmaf/ffmpeg-ac3.mp4")),
		("ffmpeg-av1", include_bytes!("data/cmaf/ffmpeg-av1.mp4")),
		("ffmpeg-dash", include_bytes!("data/cmaf/ffmpeg-dash.mp4")),
		("ffmpeg-eac3", include_bytes!("data/cmaf/ffmpeg-eac3.mp4")),
		("ffmpeg-flac", include_bytes!("data/cmaf/ffmpeg-flac.mp4")),
		("ffmpeg-h264", include_bytes!("data/cmaf/ffmpeg-h264.mp4")),
		("ffmpeg-hevc", include_bytes!("data/cmaf/ffmpeg-hevc.mp4")),
		("ffmpeg-opus", include_bytes!("data/cmaf/ffmpeg-opus.mp4")),
		("ffmpeg-vp9", include_bytes!("data/cmaf/ffmpeg-vp9.mp4")),
		("gpac-aac", include_bytes!("data/cmaf/gpac-aac.mp4")),
		("gpac-ac3", include_bytes!("data/cmaf/gpac-ac3.mp4")),
		("gpac-av1", include_bytes!("data/cmaf/gpac-av1.mp4")),
		("gpac-both", include_bytes!("data/cmaf/gpac-both.mp4")),
		("gpac-eac3", include_bytes!("data/cmaf/gpac-eac3.mp4")),
		("gpac-flac", include_bytes!("data/cmaf/gpac-flac.mp4")),
		("gpac-h264", include_bytes!("data/cmaf/gpac-h264.mp4")),
		("gpac-hevc", include_bytes!("data/cmaf/gpac-hevc.mp4")),
		("gpac-opus", include_bytes!("data/cmaf/gpac-opus.mp4")),
		("gpac-vp9", include_bytes!("data/cmaf/gpac-vp9.mp4")),
		("shaka-aac", include_bytes!("data/cmaf/shaka-aac.mp4")),
		("shaka-ac3", include_bytes!("data/cmaf/shaka-ac3.mp4")),
		("shaka-av1", include_bytes!("data/cmaf/shaka-av1.mp4")),
		("shaka-eac3", include_bytes!("data/cmaf/shaka-eac3.mp4")),
		("shaka-flac", include_bytes!("data/cmaf/shaka-flac.mp4")),
		("shaka-h264", include_bytes!("data/cmaf/shaka-h264.mp4")),
		("shaka-hevc", include_bytes!("data/cmaf/shaka-hevc.mp4")),
		("shaka-opus", include_bytes!("data/cmaf/shaka-opus.mp4")),
		("shaka-vp9", include_bytes!("data/cmaf/shaka-vp9.mp4")),
	];
	for &(name, init) in cases {
		let mut tracks = Vec::new();
		let mut reader = Demux::new();
		for part in init.chunks(13) {
			reader
				.push(part, |event| {
					if let Event::Init(movie) = event {
						for track in movie.tracks() {
							let track = track.unwrap();
							let entry = track.entries().next().unwrap().unwrap();
							tracks.push((track.id, track.timescale, entry.kind));
						}
					}
				})
				.unwrap_or_else(|err| panic!("{name}: {err}"));
		}
		assert_eq!(tracks.len(), if name == "gpac-both" { 2 } else { 1 }, "{name}");
		for (id, scale, kind) in tracks {
			let mut media = Vec::new();
			Mux::new(Limits {
				metadata: 128,
				samples: 1,
				media: 1,
			})
			.fragment(
				Run::new(id, 1, 0, RunFlags::Inherited),
				&[Input::new(b"x", 1, 0)],
				|part| media.extend(part),
			)
			.unwrap();
			let mut seen = None;
			reader
				.push(&media, |event| {
					if let Event::Start(sample) = event {
						seen = Some((sample.id, sample.timescale))
					}
				})
				.unwrap();
			assert_eq!(seen, Some((id, Some(scale))), "{name} {kind}");
		}
		reader.finish().unwrap();
	}
}

fn standalone(bytes: &[u8]) -> Result<()> {
	let mut demux = Demux::standalone(Limits {
		metadata: bytes.len(),
		samples: 8,
		media: 32,
	});
	for part in bytes.chunks(3) {
		demux.push(part, |_| {})?;
	}
	demux.finish()
}

#[test]
fn standalone_requires_media_and_timing_before_emitting_samples() {
	assert_eq!(standalone(&implicit_base_fragment(&[3])), Ok(()));
	assert_eq!(standalone(&implicit_base_fragment(&[0, 3])), Err(Error::EmptySample));
	assert_eq!(
		standalone(&implicit_base_fragment(&[3, 3])),
		Err(Error::MissingSampleDuration)
	);
	assert_eq!(standalone(&trex_only_fragment(1)), Err(Error::EmptySample));
	let make = |time: bool, runs: &[u8]| {
		let mut traf = boxed(b"tfhd", &words(&[0x10, 1, 2]));
		if time {
			traf.extend(boxed(b"tfdt", &words(&[0, 0])));
		}
		traf.extend(runs);
		boxed(
			b"moof",
			&[boxed(b"mfhd", &words(&[0, 1])), boxed(b"traf", &traf)].concat(),
		)
	};
	let single = boxed(b"trun", &words(&[0, 1]));
	let mdat = boxed(b"mdat", b"abcd");
	for (header, kind) in [
		(make(false, &single), *b"tfdt"),
		(make(true, &[]), *b"trun"),
		(boxed(b"moof", &boxed(b"mfhd", &words(&[0, 1]))), *b"traf"),
		(Vec::new(), *b"moof"),
	] {
		assert_eq!(
			standalone(&[header, mdat.clone()].concat()),
			Err(Error::Missing(FourCC::new(kind)))
		);
	}
	let moof = make(true, &single);
	let through_eof = b"\0\0\0\0free";
	assert_eq!(standalone(through_eof), Err(Error::Missing(FourCC::new(*b"moof"))));
	assert_eq!(
		standalone(&[moof.as_slice(), through_eof].concat()),
		Err(Error::Missing(FourCC::new(*b"mdat")))
	);
	assert_eq!(
		standalone(&moof[..moof.len() - 1]),
		Err(Error::Truncated(FourCC::new(*b"moof")))
	);
	assert_eq!(standalone(&moof), Err(Error::Missing(FourCC::new(*b"mdat"))));
	assert_eq!(
		standalone(&[moof.clone(), moof.clone()].concat()),
		Err(Error::Duplicate(FourCC::new(*b"moof")))
	);
	assert_eq!(
		standalone(&[moof, mdat[..9].to_vec()].concat()),
		Err(Error::Truncated(FourCC::new(*b"mdat")))
	);
	for first in [single.clone(), boxed(b"trun", &words(&[0x100, 1, 0]))] {
		let bytes = [make(true, &[first, single.clone()].concat()), mdat.clone()].concat();
		let mut reader = Demux::standalone(Limits {
			metadata: bytes.len(),
			samples: 2,
			media: 4,
		});
		assert_eq!(
			reader.push(&bytes, |e| assert!(matches!(e, Event::Fragment(_)))),
			Err(Error::MissingSampleDuration)
		);
	}
	let timed = boxed(b"trun", &words(&[0x300, 2, 1, 3, 1, 2]));
	assert_eq!(
		standalone(&[make(true, &timed), mdat].concat()),
		Err(Error::SampleRangeOutOfBounds {
			start: 3,
			size: 2,
			len: 4
		})
	);
}

#[test]
fn mp4_atom_fragment_wire_layout() {
	let mux = Mux::mp4_atom(Limits {
		metadata: 256,
		samples: 3,
		media: 8,
	});
	let mut run = Run::new(1, 0x3000, 0x41eb00, RunFlags::PerSample(&[0x02000000]));
	let sync = Input {
		composition: None,
		..Input::new(b"sample", 90_000, 0)
	};
	let mut bytes = Vec::new();
	mux.fragment(run, &[sync], |part| bytes.extend(part)).unwrap();
	// Independent mp4-atom 0.18.0 header for a single sample. tfhd uses
	// the implicit base and trun stores flags ahead of duration and size.
	let traf = [
		boxed(b"tfhd", &words(&[0, 1])),
		boxed(b"tfdt", &words(&[1 << 24, 0, 0x41eb00])),
		boxed(b"trun", &words(&[0x01000305, 1, 108, 0x02000000, 90_000, 6])),
	]
	.concat();
	let header = boxed(
		b"moof",
		&[boxed(b"mfhd", &words(&[0, 0x3000])), boxed(b"traf", &traf)].concat(),
	);
	assert_eq!(bytes, [header, boxed(b"mdat", b"sample")].concat());
	assert_eq!(standalone(&bytes), Ok(()));
	run.flags = RunFlags::PerSample(&[0]);
	let wide = Input::new(b"ab", 1, i64::from(u32::MAX));
	bytes.clear();
	mux.fragment(run, &[wide], |part| bytes.extend(part)).unwrap();
	assert_eq!(decode(&bytes, 1).unwrap()[0].0.composition, i64::from(u32::MAX));
}

#[test]
fn mp4_atom_preserves_mixed_open_gop_timing() {
	let mux = Mux::mp4_atom(Limits {
		metadata: 256,
		samples: 3,
		media: 8,
	});
	let mut bytes = Vec::new();
	let row = Input::new(b"x", 270, -630);
	let rows = [
		Input {
			duration: None,
			composition: Some(0),
			..row
		},
		row,
		Input { duration: None, ..row },
	];
	let run = Run::new(1, 1, 9000, RunFlags::PerSample(&[0x02000000, 0x10000, 0x10000]));
	let end = mux.fragment(run, &rows, |part| bytes.extend(part)).unwrap();
	assert_eq!(end, 9270);
	let samples = decode(&bytes, 5).unwrap();
	assert_eq!(
		samples
			.iter()
			.map(|(s, _)| (s.pts, s.duration, s.sync))
			.collect::<Vec<_>>(),
		[(9000, None, true), (8370, Some(270), false), (8640, None, false)]
	);
	assert_eq!(standalone(&bytes), Err(Error::MissingSampleDuration));
}

#[test]
fn cmaf_run_columns_match_the_wire_and_fail_before_output() {
	let limits = Limits {
		metadata: 256,
		samples: 2,
		media: 6,
	};
	let rows = [Input {
		data: b"abc",
		duration: None,
		composition: None,
	}; 2];
	let mut run = Run::new(1, 2, 3, RunFlags::Inherited);
	run.defaults.duration = Some(4);
	run.defaults.size = Some(3);
	run.defaults.flags = Some(0x10000);
	run.explicit_sizes = false;
	let mux = Mux::new(limits);
	for (mode, flags, extra) in [
		(RunFlags::Inherited, 1, &[][..]),
		(RunFlags::First(0), 5, &[0][..]),
		(RunFlags::PerSample(&[0, 0x10000]), 0x401, &[0, 0x10000][..]),
	] {
		run.flags = mode;
		let mut bytes: Vec<u8> = Vec::new();
		assert_eq!(mux.fragment(run, &rows, |b| bytes.extend(b)), Ok(11));
		let offset = 108 + 4 * extra.len() as u32;
		let traf = [
			boxed(b"tfhd", &words(&[0x020038, 1, 4, 3, 0x10000])),
			boxed(b"tfdt", &words(&[1 << 24, 0, 3])),
			boxed(b"trun", &words(&[&[flags, 2, offset][..], extra].concat())),
		]
		.concat();
		let moof = boxed(
			b"moof",
			&[boxed(b"mfhd", &words(&[0, 2])), boxed(b"traf", &traf)].concat(),
		);
		assert_eq!(bytes, [moof, boxed(b"mdat", b"abcabc")].concat());
	}
	for mux in [mux, Mux::mp4_atom(limits)] {
		for column in [&[0][..], &[0, 1, 2][..]] {
			run.flags = RunFlags::PerSample(column);
			assert_eq!(
				mux.fragment(run, &rows, |_| panic!("partial output")),
				Err(Error::Invalid(FourCC::new(*b"trun")))
			);
		}
		run.flags = RunFlags::Inherited;
		run.defaults.size = Some(2);
		assert_eq!(
			mux.fragment(run, &rows, |_| panic!("partial output")),
			Err(Error::Invalid(FourCC::new(*b"mdat")))
		);
		run.defaults.size = None;
		assert_eq!(
			mux.fragment(run, &rows, |_| panic!("partial output")),
			Err(Error::Invalid(FourCC::new(*b"trun")))
		);
	}
}
