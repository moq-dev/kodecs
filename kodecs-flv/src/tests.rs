use super::*;

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<Header<'_>>();
	check::<Tag<'_>>();
	check::<Script<'_>>();
	check::<AudioMessage<'_>>();
	check::<VideoMessage<'_>>();
}

#[test]
fn framing_round_trip_and_incremental_chunks() {
	let mut bytes = Vec::new();
	Header {
		audio: true,
		video: true,
		extension: &[],
	}
	.write(&mut bytes)
	.unwrap();
	Tag {
		kind: TagKind::Video,
		timestamp: u32::MAX,
		body: b"frame",
	}
	.write(&mut bytes)
	.unwrap();
	Tag {
		kind: TagKind::Audio,
		timestamp: 7,
		body: b"audio",
	}
	.write(&mut bytes)
	.unwrap();

	let mut pending = Vec::new();
	let mut header_read = false;
	let mut tags = Vec::new();
	for chunk in bytes.chunks(2) {
		pending.extend_from_slice(chunk);
		if !header_read {
			let mut cursor = pending.as_slice();
			match Header::read(&mut cursor) {
				Ok(_value) => {
					header_read = true;
					pending = cursor.to_vec();
				}
				Err(Error::Short) => continue,
				Err(error) => panic!("{error}"),
			}
		}
		loop {
			let mut cursor = pending.as_slice();
			match Tag::read(&mut cursor) {
				Ok(tag) => {
					tags.push((tag.kind, tag.timestamp, tag.body.to_vec()));
					pending = cursor.to_vec();
				}
				Err(Error::Short) => break,
				Err(error) => panic!("{error}"),
			}
		}
	}
	assert!(header_read);
	assert_eq!(
		tags,
		[
			(TagKind::Video, u32::MAX, b"frame".to_vec()),
			(TagKind::Audio, 7, b"audio".to_vec())
		]
	);
	assert!(pending.is_empty());
}

#[test]
fn script_round_trip_rejects_malformed_arguments() {
	let script = Script {
		name: b"onMetaData",
		argument: &[0, 0, 0, 0, 0, 0, 0, 0, 0],
	};
	let bytes = script.encode().unwrap();
	assert_eq!(Script::parse(&bytes).unwrap(), script);
	assert!(Script::parse(&bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn script_set_data_frame_round_trip() {
	let argument = b"\x02\x00\x0aonMetaData\0\0\0\0\0\0\0\0\0";
	let script = Script {
		name: b"@setDataFrame",
		argument,
	};
	let bytes = script.encode().unwrap();
	let tag = Tag {
		kind: TagKind::Script,
		timestamp: 0,
		body: &bytes,
	};
	assert_eq!(tag.parse_body(), Ok(TagBody::Script(script)));
	let malformed = b"\x02\0\x0d@setDataFrame\x02\0\x03bad\0";
	assert!(Script::parse(malformed).is_err());
}

#[test]
fn wire_vectors_and_bounded_chunk_round_trips() {
	let mut header = Vec::new();
	Header {
		audio: true,
		video: true,
		extension: &[],
	}
	.write(&mut header)
	.unwrap();
	assert_eq!(header, b"FLV\x01\x05\0\0\0\x09\0\0\0\0");

	let expected = b"\x09\0\0\x03\x02\x03\x04\x01\0\0\0\x01\x02\x03\0\0\0\x0e";
	let tag = Tag {
		kind: TagKind::Video,
		timestamp: 0x01_02_03_04,
		body: &[1, 2, 3],
	};
	let mut wire = Vec::new();
	tag.write(&mut wire).unwrap();
	assert_eq!(wire, expected);
	let mut cursor = wire.as_slice();
	assert_eq!(Tag::read(&mut cursor).unwrap(), tag);
	assert!(cursor.is_empty());

	for &size in &[0, 1, 7, 255, 4096] {
		let body = vec![0xa5; size];
		for timestamp in [0, 1, 0x00ff_ffff, 0x0102_0304, u32::MAX] {
			let tag = Tag {
				kind: TagKind::Audio,
				timestamp,
				body: &body,
			};
			let mut bytes = Vec::new();
			tag.write(&mut bytes).unwrap();
			let mut cursor = bytes.as_slice();
			assert_eq!(Tag::read(&mut cursor).unwrap(), tag);
			assert!(cursor.is_empty());
		}
	}
}

#[test]
fn incomplete_reads_are_transactional() {
	let mut header = b"FLV\x01\x05\0\0\0\x09".as_slice();
	assert_eq!(Header::read(&mut header), Err(Error::Short));
	assert_eq!(header, b"FLV\x01\x05\0\0\0\x09");
	let mut tag = b"\x09\0\0\0\0\0\0\0\0\0\0".as_slice();
	assert_eq!(Tag::read(&mut tag), Err(Error::Short));
	assert_eq!(tag.len(), 11);
}

#[test]
fn generated_tags_preserve_bytes_and_cursors() {
	let mut seed = 0x117a_9e37_u32;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 17;
		seed ^= seed << 5;
		seed
	};
	for _ in 0..256 {
		let payload = (0..next() % 2048).map(|_| next() as u8).collect::<Vec<_>>();
		let expected = Tag {
			kind: [TagKind::Audio, TagKind::Video, TagKind::Script][next() as usize % 3],
			timestamp: next(),
			body: &payload,
		};
		let mut bytes = Vec::new();
		expected.write(&mut bytes).unwrap();
		let size = payload.len() as u32;
		assert_eq!(&bytes[1..4], &size.to_be_bytes()[1..]);
		assert_eq!(&bytes[4..8], &expected.timestamp.rotate_left(8).to_be_bytes());
		assert_eq!(&bytes[11 + payload.len()..], &(11 + size).to_be_bytes());
		let mut end = 0;
		while end < bytes.len() {
			let mut cursor = &bytes[..end];
			assert_eq!(Tag::read(&mut cursor), Err(Error::Short));
			assert_eq!(cursor, &bytes[..end]);
			end += 1 + next() as usize % 97;
		}
		bytes.extend_from_slice(b"suffix");
		let mut cursor = bytes.as_slice();
		assert_eq!(Tag::read(&mut cursor).unwrap(), expected);
		assert_eq!(cursor, b"suffix");
	}
}

#[test]
fn complete_files_are_limited_per_tag() {
	let mut bytes = Vec::new();
	let header = Header {
		audio: true,
		video: false,
		extension: b"ext",
	};
	header.write(&mut bytes).unwrap();
	let chunk = vec![7; 1 << 20];
	let tag = Tag {
		kind: TagKind::Audio,
		timestamp: 9,
		body: &chunk,
	};
	for _ in 0..17 {
		tag.write(&mut bytes).unwrap();
	}
	let mut input = bytes.as_slice();
	assert_eq!(Header::read(&mut input).unwrap(), header);
	for _ in 0..17 {
		assert_eq!(Tag::read(&mut input).unwrap(), tag);
	}
	assert!(input.is_empty());
	assert_eq!(api::write_tag(8, 0, 0x100_0000), Err(api::Error::TooLarge));
}

#[test]
fn malformed_framing_keeps_prior_records() {
	let h = b"FLV\x01\x05\0\0\0\x0ax\0\0\0\0";
	for end in 0..h.len() {
		let mut input = &h[..end];
		assert_eq!(Header::read(&mut input), Err(Error::Short));
		assert_eq!(input, &h[..end]);
	}
	for (pos, value, error) in [
		(0, 0, Error::Header),
		(3, 2, Error::Header),
		(4, 7, Error::Header),
		(8, 8, Error::Header),
		(13, 1, Error::PreviousSize),
	] {
		let mut invalid = *h;
		invalid[pos] = value;
		assert_eq!(Header::read(&mut invalid.as_slice()), Err(error));
	}
	let tag = Tag {
		kind: TagKind::Video,
		timestamp: 0,
		body: b"x",
	};
	let mut bytes = Vec::new();
	tag.write(&mut bytes).unwrap();
	let n = bytes.len();
	for (pos, value, error) in [(0, 15, Error::Tag), (8, 1, Error::Tag), (n - 1, 0, Error::PreviousSize)] {
		bytes.truncate(n);
		tag.write(&mut bytes).unwrap();
		bytes[n + pos] = value;
		let mut input = bytes.as_slice();
		assert_eq!(Tag::read(&mut input).unwrap(), tag);
		assert_eq!(Tag::read(&mut input), Err(error));
		assert_eq!(input, &bytes[n..]);
	}
	assert_eq!(TagKind::try_from(15), Err(Error::Tag));
}

#[test]
fn nested_script_values_are_bounded_and_complete() {
	let data = b"\x02\0\x0aonMetaData\x08\0\0\0\0\0\x01k\x0a\0\0\0\x02\x05\x03\0\0\x09\0\0\x09";
	assert_eq!(Script::parse(data).unwrap().encode().unwrap(), data);
	for end in 0..data.len() {
		assert!(Script::parse(&data[..end]).is_err());
	}
	let mut nested = vec![3];
	for _ in 1..16 {
		nested.extend_from_slice(b"\0\x01k\x03");
	}
	nested.extend_from_slice(&[0, 0, 9].repeat(16));
	assert!(
		Script {
			name: b"event",
			argument: &nested
		}
		.encode()
		.is_ok()
	);
	let deep = [b"\x03\0\x01k".as_slice(), &nested, &[0, 0, 9]].concat();
	for arg in [
		deep.as_slice(),
		&[5, 5],
		&[12, 255, 255, 255, 255],
		&[9],
		&[10, 0, 0, 0, 2, 5],
	] {
		assert!(
			Script {
				name: b"event",
				argument: arg
			}
			.encode()
			.is_err()
		);
	}
}

/// Tags written by FFmpeg 9.0.2 `-c:v libx265 -color_primaries bt2020 -color_trc
/// smpte2084 -colorspace bt2020nc` and by plain SDR `-c:v libaom-av1`.
#[test]
fn ffmpeg_metadata_tags_round_trip() {
	let hevc = b"\x09\0\0\x43\0\0\0\0\0\0\0\xd4hvc1\x02\0\x09colorInfo\x03\0\x0bcolorConfig\x03\0\x12matrixCoefficients\0\x40\x22\0\0\0\0\0\0\0\0\x09\0\0\x09\0\0\0\x4e";
	let av1 =
		b"\x09\0\0\x26\0\0\0\0\0\0\0\xd4av01\x02\0\x09colorInfo\x03\0\x0bcolorConfig\x03\0\0\x09\0\0\x09\0\0\0\x31";
	for (wire, codec) in [(hevc.as_slice(), FourCC::HVC1), (av1, FourCC::AV01)] {
		let mut input = wire;
		let tag = Tag::read(&mut input).unwrap();
		assert!(input.is_empty());
		let TagBody::Video(video) = tag.parse_body().unwrap() else {
			panic!("expected video")
		};
		let data = &tag.body[5..];
		assert_eq!(
			video,
			VideoMessage::Enhanced(VideoPacket::Metadata {
				frame_type: MetadataFrameType::default(),
				tracks: Tracks::Single { codec, data },
			})
		);
		assert_eq!(Script::parse(data).unwrap().name, b"colorInfo");
		let body = video.encode().unwrap();
		let mut out = Vec::new();
		Tag { body: &body, ..tag }.write(&mut out).unwrap();
		assert_eq!(out, wire);
	}
}

fn audio_vector(bytes: &[u8], expected: AudioMessage<'_>) {
	let tag = Tag {
		kind: TagKind::Audio,
		timestamp: 0,
		body: bytes,
	};
	assert_eq!(tag.parse_body(), Ok(TagBody::Audio(expected)));
	assert_eq!(expected.encode().unwrap(), bytes);
	assert_eq!(AudioMessage::parse(bytes).unwrap().encode().unwrap(), bytes);
}

fn video_vector(bytes: &[u8], expected: VideoMessage<'_>) {
	let tag = Tag {
		kind: TagKind::Video,
		timestamp: 0,
		body: bytes,
	};
	assert_eq!(tag.parse_body(), Ok(TagBody::Video(expected)));
	assert_eq!(expected.encode().unwrap(), bytes);
	assert_eq!(VideoMessage::parse(bytes).unwrap().encode().unwrap(), bytes);
}

#[test]
fn legacy_packets_and_flags() {
	for flags in 0..=15 {
		for (wire, packet) in [
			(
				[0xa0 | flags, 0, 0x12, 0x10],
				LegacyAudio::AacSequenceStart(b"\x12\x10"),
			),
			([0xa0 | flags, 1, 0x12, 0x10], LegacyAudio::AacCodedFrames(b"\x12\x10")),
			([0x20 | flags, 0xff, 0xfa, 0], LegacyAudio::Mp3(b"\xff\xfa\0")),
		] {
			audio_vector(
				&wire,
				AudioMessage::Legacy {
					flags: flags.try_into().unwrap(),
					packet,
				},
			);
		}
	}
	assert_eq!(AudioFlags::try_from(16), Err(Error::Packet));

	for (wire, packet) in [
		(b"\x17\0\0\0\0avcC".as_slice(), LegacyAvc::SequenceStart(b"avcC")),
		(
			b"\x17\x01\xff\xff\xfeX",
			LegacyAvc::CodedFrames(CodedFrame {
				composition_time: -2,
				payload: b"X",
			}),
		),
		(b"\x17\x02\0\0\0", LegacyAvc::SequenceEnd(b"")),
	] {
		video_vector(
			wire,
			VideoMessage::Legacy {
				frame_type: FrameType::KeyFrame,
				packet,
			},
		);
	}
}

#[test]
fn enhanced_audio_layouts() {
	audio_vector(
		b"\x95\0Opus\x07OpusHead",
		AudioMessage::Enhanced(AudioPacket::SequenceStart(Tracks::OneTrack {
			codec: FourCC::OPUS,
			id: 7,
			data: b"OpusHead",
		})),
	);
	audio_vector(
		b"\x92mp4a",
		AudioMessage::Enhanced(AudioPacket::SequenceEnd(Tracks::Single {
			codec: FourCC::MP4A,
			data: b"",
		})),
	);
	audio_vector(
		b"\x94fLaCconfig",
		AudioMessage::Enhanced(AudioPacket::MultichannelConfig(Tracks::Single {
			codec: FourCC::FLAC,
			data: b"config",
		})),
	);

	let records = [
		Track {
			id: 5,
			data: b"x".as_slice(),
		},
		Track { id: 6, data: b"y" },
	];
	audio_vector(
		b"\x95\x11Opus\x05\0\0\x01x\x06\0\0\x01y",
		AudioMessage::Enhanced(AudioPacket::CodedFrames(Tracks::ManyTracks {
			codec: FourCC::OPUS,
			tracks: TrackList::new(&records).unwrap(),
		})),
	);
	let mixed = [
		CodecTrack {
			codec: FourCC::MP3,
			id: 0,
			data: b"".as_slice(),
		},
		CodecTrack {
			codec: FourCC(*b"????"),
			id: 255,
			data: b"x",
		},
	];
	audio_vector(
		b"\x95\x21.mp3\0\0\0\0????\xff\0\0\x01x",
		AudioMessage::Enhanced(AudioPacket::CodedFrames(Tracks::ManyCodecs {
			tracks: TrackList::new(&mixed).unwrap(),
		})),
	);
}

#[test]
fn enhanced_video_configuration_and_offsets() {
	video_vector(
		b"\x90av01\x81\0\x0c\0",
		VideoMessage::Enhanced(VideoPacket::SequenceStart {
			frame_type: FrameType::KeyFrame,
			tracks: Tracks::Single {
				codec: FourCC::AV01,
				data: b"\x81\0\x0c\0",
			},
		}),
	);
	video_vector(
		b"\x91vvc1\0\x01\x90ab",
		VideoMessage::Enhanced(VideoPacket::CodedFrames {
			frame_type: FrameType::KeyFrame,
			tracks: Tracks::Single {
				codec: FourCC::VVC1,
				data: CodedFrame {
					composition_time: 400,
					payload: b"ab",
				},
			},
		}),
	);
	video_vector(
		b"\xa6\x01vvc1\x03\xff\xff\xfeab",
		VideoMessage::Enhanced(VideoPacket::CodedFrames {
			frame_type: FrameType::InterFrame,
			tracks: Tracks::OneTrack {
				codec: FourCC::VVC1,
				id: 3,
				data: CodedFrame {
					composition_time: -2,
					payload: b"ab",
				},
			},
		}),
	);
	video_vector(
		b"\xa3vvc1ab",
		VideoMessage::Enhanced(VideoPacket::CodedFramesX {
			frame_type: FrameType::InterFrame,
			tracks: Tracks::Single {
				codec: FourCC::VVC1,
				data: b"ab",
			},
		}),
	);
}

#[test]
fn mixed_codecs_borrow_payloads_and_apply_cts_per_track() {
	let wire = b"\x96\x21avc1\x03\0\0\x05\xff\xff\xffabav01\x07\0\0\x01c";
	let records = [
		CodecTrack {
			id: 3,
			codec: FourCC::AVC1,
			data: CodedFrame {
				composition_time: -1,
				payload: b"ab",
			},
		},
		CodecTrack {
			id: 7,
			codec: FourCC::AV01,
			data: CodedFrame {
				composition_time: 0,
				payload: b"c",
			},
		},
	];
	video_vector(
		wire,
		VideoMessage::Enhanced(VideoPacket::CodedFrames {
			frame_type: FrameType::KeyFrame,
			tracks: Tracks::ManyCodecs {
				tracks: TrackList::new(&records).unwrap(),
			},
		}),
	);
	let VideoMessage::Enhanced(VideoPacket::CodedFrames {
		tracks: Tracks::ManyCodecs { tracks },
		..
	}) = VideoMessage::parse(wire).unwrap()
	else {
		panic!("expected multiple codecs")
	};
	assert!(std::ptr::eq(tracks.iter().next().unwrap().data.payload, &wire[13..15]));
	assert!(std::ptr::eq(tracks.iter().last().unwrap().data.payload, &wire[23..]));
}

#[test]
fn offsets_are_signed_and_per_record() {
	let wire = b"\xa6\x11hvc1\x08\0\0\x04\x80\0\0a\x09\0\0\x04\x7f\xff\xffb";
	let records = [
		Track {
			id: 8,
			data: CodedFrame {
				composition_time: -8388608,
				payload: b"a",
			},
		},
		Track {
			id: 9,
			data: CodedFrame {
				composition_time: 8388607,
				payload: b"b",
			},
		},
	];
	video_vector(
		wire,
		VideoMessage::Enhanced(VideoPacket::CodedFrames {
			frame_type: FrameType::InterFrame,
			tracks: Tracks::ManyTracks {
				codec: FourCC::HVC1,
				tracks: TrackList::new(&records).unwrap(),
			},
		}),
	);

	for (codec, composition_time) in [(FourCC::HVC1, -8388609), (FourCC::AVC1, 8388608), (FourCC::VP09, 1)] {
		let video = VideoMessage::Enhanced(VideoPacket::CodedFrames {
			frame_type: FrameType::KeyFrame,
			tracks: Tracks::Single {
				codec,
				data: CodedFrame {
					composition_time,
					payload: b"x",
				},
			},
		});
		assert_eq!(video.encode(), Err(Error::CompositionTime));
	}
}

#[test]
fn enforce_body_limit_across_tracks() {
	// Each record fits separately, but their payloads already total 2^24.
	let payload = vec![0; 1 << 23];
	let records = [0, 1].map(|id| Track {
		id,
		data: payload.as_slice(),
	});
	let audio = AudioMessage::Enhanced(AudioPacket::CodedFrames(Tracks::ManyTracks {
		codec: FourCC::OPUS,
		tracks: TrackList::new(&records).unwrap(),
	}));
	assert_eq!(audio.encode(), Err(Error::TooLarge));
}

/// The prefixes and the payload fill the 24-bit body size exactly, and not a byte more.
#[test]
fn records_fill_the_body_limit() {
	const MOST: usize = 0xff_ffff;
	for (layout, prefix) in [
		(api::Layout::Single, 0),
		(api::Layout::OneTrack, 1),
		(api::Layout::ManyTracks, 4),
		(api::Layout::ManyCodecs, 8),
	] {
		for (codec, extra) in [(FourCC::HVC1, 3), (FourCC::AV01, 0)] {
			let tracks = api::Tracks {
				layout,
				codec: codec.0,
				offsets: true,
			};
			for written in [0, 6, 1 << 23] {
				let room = MOST - written - prefix - extra;
				let (_, size) = api::write_track(tracks, written, 0, 0, room).unwrap();
				assert_eq!(size, prefix + extra);
				for size in [room + 1, MOST + 1, usize::MAX] {
					assert_eq!(api::write_track(tracks, written, 0, 0, size), Err(api::Error::TooLarge));
				}
			}
			for written in [MOST + 1, usize::MAX] {
				assert_eq!(api::write_track(tracks, written, 0, 0, 0), Err(api::Error::TooLarge));
			}
		}
	}
}

#[test]
fn reject_invalid_media_before_exposing_tracks() {
	for (bytes, error) in [
		(b"\xb0".as_slice(), Error::UnsupportedCodec),
		(b"\xaf\x04x", Error::Packet),
		(b"\x97\x02\x00\x00\x00\x01Opus", Error::Packet),
		(b"\x95\x11Opus", Error::Short),
		(b"\x95\x21Opus\x01\0\0\0mp4a\x02\0\0\x01", Error::Short),
	] {
		assert_eq!(AudioMessage::parse(bytes), Err(error));
	}
	for (bytes, error) in [
		(b"\x12".as_slice(), Error::UnsupportedCodec),
		(b"\x97\x02\x00\x00\x00\x01hvc1", Error::Packet),
		(b"\x17\0\0\0\x01", Error::CompositionTime),
		(b"\x91hvc1\x00\x00", Error::Short),
		(b"\x91vvc1\0\0", Error::Short),
		(b"\x96\x30av01x", Error::Packet),
		(b"\x57\x04", Error::Packet),
		(b"\x96\x11hvc1\x08\0\0\x03\0\0\0\x09\0\0\x02\0\0", Error::Short),
	] {
		assert_eq!(VideoMessage::parse(bytes), Err(error));
	}
	assert_eq!(TrackList::<Track<&[u8]>>::new(&[]), Err(Error::Packet));
}

#[test]
fn frame_type_is_ignored_only_for_metadata() {
	for frame in 0..8 {
		let coded = (1..=4).contains(&frame);
		assert_eq!(FrameType::try_from(frame).is_ok(), coded);
		for packet in 0..6 {
			let single = [&[0x80 | (frame << 4) | packet], b"hvc1\0\0\0x".as_slice()].concat();
			let one = [&[0x86 | (frame << 4), packet], b"hvc1\x07\0\0\0x".as_slice()].concat();
			for wire in [single, one] {
				let parsed = VideoMessage::parse(&wire);
				if packet == 4 || coded {
					let video = parsed.unwrap();
					if packet == 4 {
						let VideoMessage::Enhanced(VideoPacket::Metadata { frame_type, .. }) = video else {
							panic!("expected metadata")
						};
						assert_eq!(frame_type.get(), frame);
					}
					assert_eq!(video.encode().unwrap(), wire);
				} else {
					assert_eq!(parsed, Err(Error::Packet));
				}
			}
		}
	}
	assert_eq!(MetadataFrameType::try_from(8), Err(Error::Packet));
	// New multitrack metadata uses 1. Preserve 5 when relaying existing bytes,
	// even though a receiver may treat that outer header as a command.
	let many = b"\x96\x14hvc1\x01\0\0\x01a\x02\0\0\x01b";
	let records = [
		Track {
			id: 1,
			data: b"a".as_slice(),
		},
		Track { id: 2, data: b"b" },
	];
	let tracks = Tracks::ManyTracks {
		codec: FourCC::HVC1,
		tracks: TrackList::new(&records).unwrap(),
	};
	video_vector(
		many,
		VideoMessage::Enhanced(VideoPacket::Metadata {
			frame_type: MetadataFrameType::try_from(1).unwrap(),
			tracks,
		}),
	);
	let existing = b"\xd6\x14hvc1\x01\0\0\x01a\x02\0\0\x01b";
	let parsed = VideoMessage::parse(existing).unwrap();
	assert_eq!(
		parsed,
		VideoMessage::Enhanced(VideoPacket::Metadata {
			frame_type: MetadataFrameType::try_from(5).unwrap(),
			tracks,
		})
	);
	assert_eq!(parsed.encode().unwrap(), existing);
}
