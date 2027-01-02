#![forbid(unsafe_code)]
use crate::{
	api::{self, Fields},
	boxes::{id, siblings},
	fmp4::RunFlags,
	inspect::entries,
	tables::*,
	writer::*,
	*,
};
use std::num::NonZeroU32;

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<crate::fmp4::Stream>();
	check::<crate::fmp4::Demux>();
	check::<crate::mp4::Indexer>();
	check::<crate::mp4::Writer>();
	check::<crate::mp4::Repair>();
	check::<crate::mp4::Finish>();
	check::<SttsView<'_>>();
}

fn boxed(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
	let mut out = Vec::new();
	append(&mut out, id(kind), data).unwrap();
	out
}

fn words(values: &[u32]) -> Vec<u8> {
	values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn body(data: &[u8]) -> &[u8] {
	api::next_box(data, None).unwrap().unwrap().body
}

#[test]
fn header_boundaries_and_transactional_errors() {
	let kind = id(b"mdat");
	let last_short = u64::from(u32::MAX) - 8;
	for (len, width) in [
		(0, 8),
		(last_short, 8),
		(last_short + 1, 16),
		(5u64 << 30, 16),
		(u64::MAX - 16, 16),
	] {
		let mut out = vec![42];
		write_header(&mut out, kind, len).unwrap();
		assert_eq!(out.len(), width + 1);
		let header = api::header(&out[1..]).unwrap();
		assert_eq!(header.kind, kind);
		assert_eq!(header.size, Some(len));
		assert_eq!(usize::from(header.header_len), width);
		if width == 16 {
			assert_eq!(&out[1..9], b"\0\0\0\x01mdat");
			assert_eq!(&out[9..], &(len + 16).to_be_bytes());
		}
	}
	let mut out = vec![42];
	for len in [u64::MAX - 15, u64::MAX] {
		assert_eq!(write_header(&mut out, kind, len), Err(Error::TooLarge(kind.into())));
		assert_eq!(out, [42]);
	}
	assert_eq!(api::header(b"\0\0\0\0mdat").unwrap().size, None);
	assert_eq!(api::next_box(b"\0\0\0\0mdat123", None).unwrap().unwrap().body, b"123");
	assert!(api::header(b"\0\0\0\x07mdat").is_err());
	assert!(api::header(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x0f").is_err());
	let err = Error::fault(api::next_box(b"\0\0\0\x10moov", None).unwrap_err());
	assert_eq!(err, Error::Truncated(id(b"moov").into()));
	assert!(err.to_string().contains("moov"));
}

#[test]
fn sibling_extents_and_padding() {
	let k = id(b"moov");
	for n in 1..8 {
		let mut children = boxed(b"free", b"abc");
		children.extend(vec![0; n]);
		assert_eq!(
			api::unique(&children, Some(k), id(b"free")),
			Ok(Some(b"abc".as_slice()))
		);
		assert!(api::unique(&children, None, id(b"free")).is_err());
		*children.last_mut().unwrap() = 1;
		assert!(api::unique(&children, Some(k), id(b"free")).is_err());
	}
	assert!(api::next_box(b"\0\0\0\0trak", Some(k)).is_err());
	assert!(api::unique(&boxed(b"trak", &[]).repeat(2), Some(k), id(b"trak")).is_err());
	let mut bad = siblings(b"\0\0\0\x01trak", k, None);
	assert!(bad.next().unwrap().is_err());
	assert!(bad.next().is_none());
}

#[test]
fn table_layouts_are_versioned_and_lazy() {
	let max = u32::MAX;
	let pair = words(&[0, 1, 3, max]);
	assert_eq!(
		SttsView::new(&pair).unwrap().iter().next().unwrap().unwrap(),
		Fields::Time(3, max)
	);
	assert_eq!(
		CttsView::new(&pair).unwrap().iter().next().unwrap().unwrap(),
		Fields::Composition(3, -1)
	);
	let signed = words(&[1 << 24, 1, 3, max]);
	assert_eq!(
		CttsView::new(&signed).unwrap().iter().next().unwrap().unwrap(),
		Fields::Composition(3, -1)
	);
	assert_eq!(
		Co64View::new(&pair).unwrap().iter().next().unwrap().unwrap(),
		Fields::Offset((3u64 << 32) | u64::from(max))
	);
	let chunk = words(&[0, 1, 2, 3, 4]);
	assert_eq!(
		StscView::new(&chunk).unwrap().iter().next().unwrap().unwrap(),
		Fields::Chunk(2, 3, 4)
	);
	let one = words(&[0, 1, 9]);
	assert_eq!(
		StssView::new(&one).unwrap().iter().next().unwrap().unwrap(),
		Fields::Number(9)
	);
	assert_eq!(
		StcoView::new(&one).unwrap().iter().next().unwrap().unwrap(),
		Fields::Number(9)
	);
	for kind in [
		b"stts", b"ctts", b"stco", b"co64", b"stsc", b"stss", b"stsz", b"elst", b"trun",
	] {
		assert!(api::table(id(kind), &words(&[2 << 24, 0])).is_err());
		assert!(api::table(id(kind), &words(&[0x800000, 0])).is_err());
		assert!(api::table(id(kind), &words(&[0, 0, 7, 9])).is_err());
	}
	assert!(SttsView::new(&words(&[0, max])).is_err());
	assert!(StszView::new(&words(&[0, 0, max])).is_err());
	assert!(StszView::new(&words(&[1 << 24, 0, 0])).is_err());
	assert!(StszView::new(&words(&[0, 9, 1, 9])).is_err());
	let sizes = words(&[0, 0, 2, 5, 7]);
	let t = StszView::new(&sizes).unwrap();
	assert_eq!(t.constant(), None);
	assert_eq!(
		t.iter().collect::<Result<Vec<_>>>().unwrap(),
		[Fields::Number(5), Fields::Number(7)]
	);
	let mut out = vec![];
	constant_sizes(&mut out, NonZeroU32::new(10).unwrap(), max).unwrap();
	let fixed = StszView::new(body(&out)).unwrap();
	assert_eq!(fixed.constant().unwrap().get(), 10);
	assert_eq!(fixed.iter().next().unwrap().unwrap(), Fields::Number(10));
	assert_eq!(out.len(), 20);
}

#[test]
fn edits_and_fragment_overrides() {
	for mut edit in [
		words(&[0, 1, 9, u32::MAX, 0x10000]),
		words(&[1 << 24, 1, 0, 9, u32::MAX, u32::MAX, 0x10000]),
	] {
		assert_eq!(
			ElstView::new(&edit).unwrap().iter().next().unwrap().unwrap(),
			(9, -1, 1, 0)
		);
		*edit.last_mut().unwrap() = 3;
		assert_eq!(
			ElstView::new(&edit).unwrap().iter().next().unwrap().unwrap(),
			(9, -1, 1, 3)
		);
	}
	assert!(TrunView::new(&words(&[0x404, 1, 7, 8])).is_err());
	let run = words(&[5, u32::MAX, u32::MAX, 77]);
	let view = TrunView::new(&run).unwrap();
	assert_eq!(view.data_offset(), Some(-1));
	assert_eq!(view.count(), u32::MAX);
	let mut rows = view.iter();
	assert_eq!(rows.next().unwrap().unwrap().flags, Some(77));
	assert_eq!(rows.next().unwrap().unwrap().flags, None);
	for (v, offset) in [(0, i64::from(u32::MAX)), (1, -1)] {
		let data = words(&[(v << 24) | 0xf00, 1, 2, 3, 4, u32::MAX]);
		let row = TrunView::new(&data).unwrap().iter().next().unwrap().unwrap();
		assert_eq!(
			(row.duration, row.size, row.flags, row.composition),
			(Some(2), Some(3), Some(4), Some(offset))
		);
	}
}

#[test]
fn fragment_header_and_checked_run_extent() {
	let mfhd = boxed(b"mfhd", &words(&[0, 13]));
	let tfhd = boxed(b"tfhd", &words(&[0x20038, 7, 10, 20, 30]));
	let tfdt = boxed(b"tfdt", &words(&[1 << 24, 1, 9]));
	let mut traf = [tfhd, tfdt].concat();
	append(&mut traf, id(b"trun"), &words(&[0, u32::MAX])).unwrap();
	append(&mut traf, id(b"trun"), &words(&[0, 2])).unwrap();
	let data = boxed(b"moof", &[mfhd.clone(), boxed(b"traf", &traf)].concat());
	let f = Fragment::parse(&data).unwrap();
	assert_eq!(f.sequence, 13);
	let t = f.tracks().next().unwrap().unwrap();
	assert_eq!(
		t.defaults,
		Defaults {
			id: 7,
			description: None,
			duration: Some(10),
			size: Some(20),
			flags: Some(30)
		}
	);
	assert_eq!(t.decode_time, Some((1u64 << 32) + 9));
	assert_eq!(t.sample_count, (1u64 << 32) + 1);
	assert!(t.default_base_is_moof);
	append(&mut traf, id(b"trun"), &words(&[0x100, u32::MAX])).unwrap();
	let bad = boxed(b"moof", &[mfhd, boxed(b"traf", &traf)].concat());
	assert!(Fragment::parse(&bad).unwrap().tracks().next().unwrap().is_err());
	assert!(api::sequence(&words(&[1 << 24, 0])).is_err());
}

fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
	[vec![tag, u8::try_from(body.len()).unwrap()], body.to_vec()].concat()
}
/// An `esds` body with the given codec and bitrates, and extra siblings after
/// the decoder specific info, the sync layer config and the ES descriptor.
fn esds(head: (u8, u32, u32), decoder: &[u8], es: &[u8], root: &[u8]) -> Vec<u8> {
	let mut config = vec![head.0, 0x15, 0, 0, 0];
	config.extend_from_slice(&words(&[head.1, head.2]));
	config.extend_from_slice(decoder);
	let es = [vec![0, 2, 0], descriptor(4, &config), descriptor(6, &[2]), es.to_vec()].concat();
	[vec![0; 4], descriptor(3, &es), root.to_vec()].concat()
}

const AAC: (u8, u32, u32) = (0x40, 128_000, 96_000);

#[test]
fn bounded_esds_and_wave() {
	assert_eq!(api::esds(&esds(AAC, &[], &[], &[])).unwrap().config, None);
	assert!(api::esds(&esds(AAC, &descriptor(5, &[]), &[], &[])).is_err());
	assert!(api::esds(&[0, 0, 0, 0, 3, 128, 128, 128, 128, 0]).is_err());
	let nested = descriptor(3, &[0, 0, 0]);
	let attack = [vec![0; 4], descriptor(3, &[vec![0; 3], nested].concat())].concat();
	assert!(api::esds(&attack).is_err());
	let valid = esds(AAC, &descriptor(5, &[0x11, 0x90]), &[], &[]);
	for n in 0..valid.len() {
		assert!(api::esds(&valid[..n]).is_err());
	}
	let mut bad = valid.clone();
	bad[0] = 1;
	assert!(api::esds(&bad).is_err());
	let expected = api::esds(&valid).unwrap();
	assert_eq!(expected.config, Some([0x11, 0x90].as_slice()));
	let direct = boxed(b"esds", &valid);
	let mut wave = [boxed(b"frma", b"mp4a"), direct.clone(), vec![0; 4]].concat();
	let wrapped = boxed(b"wave", &wave);
	assert_eq!(api::audio_esds(&wrapped), Ok(Some(expected)));
	assert_eq!(api::audio_esds(&boxed(b"wave", &[0; 4])), Ok(None));
	assert!(api::audio_esds(&[direct, wrapped.clone()].concat()).is_err());
	assert!(api::audio_esds(&boxed(b"wave", &wrapped)).is_err());
	*wave.last_mut().unwrap() = 1;
	assert!(api::audio_esds(&boxed(b"wave", &wave)).is_err());
	assert!(api::audio_esds(&boxed(b"wave", b"\0\0\0\0junk")).is_err());
	assert!(api::audio_esds(&boxed(b"wave", b"\0\0\0\x10junk")).is_err());
}

#[test]
fn esds_skips_unknown_siblings_only() {
	let info = descriptor(5, &[0x11, 0x90]);
	let plain = esds(AAC, &info, &[], &[]);
	let expected = api::esds(&plain).unwrap();
	// Profile level, language and extension descriptors. The bodies hold what would
	// be a nested ES descriptor, which must be skipped rather than followed.
	for tag in [0x14, 0x43, 0x7f] {
		let short = descriptor(tag, &descriptor(3, &[0, 0, 0]));
		// The same body behind a padded four-byte length.
		let long = [vec![tag, 0x80, 0x80, 0x80], short[1..].to_vec()].concat();
		let empty = descriptor(tag, &[]);
		let extra = [short, long, empty].concat();
		let before = [extra.clone(), info.clone()].concat();
		for data in [
			esds(AAC, &[info.clone(), extra.clone()].concat(), &[], &[]),
			esds(AAC, &before, &[], &[]),
			esds(AAC, &info, &extra, &[]),
			esds(AAC, &info, &[], &extra),
		] {
			assert_eq!(api::esds(&data), Ok(expected), "tag {tag:#x}");
		}
		// A length past the parent, an unterminated length, and a bare tag.
		for bad in [vec![tag, 1], vec![tag, 0x80, 0x80, 0x80, 0x80, 0], vec![tag]] {
			assert!(api::esds(&esds(AAC, &[info.clone(), bad.clone()].concat(), &[], &[])).is_err());
			assert!(api::esds(&esds(AAC, &info, &bad, &[])).is_err());
			assert!(api::esds(&esds(AAC, &info, &[], &bad)).is_err());
		}
	}
	// Known descriptors may neither repeat nor move, even behind a skipped one.
	for tag in [0, 3, 4, 5, 6, 0xff] {
		let known = descriptor(tag, &[0; 13]);
		for bad in [known.clone(), [descriptor(0x14, &[1]), known].concat()] {
			assert!(api::esds(&esds(AAC, &[info.clone(), bad.clone()].concat(), &[], &[])).is_err());
			assert!(api::esds(&esds(AAC, &info, &bad, &[])).is_err());
			assert!(api::esds(&esds(AAC, &info, &[], &bad)).is_err());
		}
	}
}

#[test]
fn esds_exposes_codec_and_bitrates() {
	let mut sound = vec![0; 28];
	sound[7] = 1;
	for (codec, max, avg) in [
		AAC,
		(0x6b, 320_000, 0),  // MP3
		(0xdd, u32::MAX, 1), // Vorbis
	] {
		let data = esds((codec, max, avg), &descriptor(5, &[1, 2]), &[], &[]);
		let bytes = boxed(b"mp4a", &[sound.clone(), boxed(b"esds", &data)].concat());
		let entry = entries(&bytes, 0).next().unwrap().unwrap();
		assert_eq!(entry.config, Some([1, 2].as_slice()));
		assert_eq!(
			entry.audio.unwrap().esds,
			Some(Esds {
				object_type_indication: codec,
				max_bitrate: max,
				avg_bitrate: avg,
			})
		);
	}
	let bytes = boxed(b"mp4a", &sound);
	let entry = entries(&bytes, 0).next().unwrap().unwrap();
	assert_eq!((entry.config, entry.audio.unwrap().esds), (None, None));
}

#[test]
fn quicktime_v2_uses_extended_channels_and_rate() {
	let mut data = vec![0; 28];
	data[7] = 1;
	data[9] = 2;
	data[17] = 2;
	data.extend_from_slice(&72u32.to_be_bytes());
	data.extend_from_slice(&96000.25f64.to_be_bytes());
	data.extend_from_slice(&70000u32.to_be_bytes());
	data.extend_from_slice(&[0; 20]);
	let bytes = boxed(b"mp4a", &data);
	let sound = entries(&bytes, 0).next().unwrap().unwrap().audio.unwrap();
	assert_eq!(sound.channels, 70000);
	assert_eq!(sound.sample_rate(), 96000.25);
	data[7] = 0;
	assert!(api::describe(id(b"mp4a"), &data, 0).is_err());
	data[7] = 1;
	data[9] = 3;
	assert!(api::describe(id(b"mp4a"), &data, 0).is_err());
}

/// FFmpeg writes a version 1 `stsd` for PCM above 65535 Hz. Its version 1 entries hold boxes where
/// QuickTime's hold 16 bytes of fields.
#[test]
fn iso_v1_uses_the_sampling_rate_box() {
	let mut data = vec![0; 28];
	data[7] = 1;
	data[9] = 1;
	data[17] = 2;
	data[24..28].copy_from_slice(&(48_000u32 << 16).to_be_bytes());
	let rate = |table: u8, body: &[u8]| {
		let bytes = boxed(b"mp4a", body);
		let sound = entries(&bytes, table).next().unwrap()?.audio.unwrap();
		assert_eq!(sound.channels, 2);
		Ok::<_, Error>(sound.sample_rate())
	};
	assert_eq!(rate(1, &data), Ok(48_000.0));
	assert!(rate(0, &data).is_err());
	let srat = [data.clone(), boxed(b"srat", &words(&[0, 192_000]))].concat();
	assert_eq!(rate(1, &srat), Ok(192_000.0));
	// The same bytes are QuickTime's in a version 0 table, where a rate box means nothing.
	assert_eq!(rate(0, &srat), Ok(48_000.0));
	for bad in [words(&[1 << 24, 1]), words(&[0]), words(&[0, 1, 2])] {
		assert!(rate(1, &[data.clone(), boxed(b"srat", &bad)].concat()).is_err());
	}
	let mut stsd = words(&[1 << 24, 1]);
	stsd.extend(boxed(b"mp4a", &srat));
	assert_eq!(api::descriptions(&stsd).unwrap().0, 1);
}

#[test]
fn timing_defaults_and_rejected_sentinels_are_atomic() {
	let mut out = vec![42];
	for kind in [id(b"mvhd"), id(b"tkhd"), id(b"mdhd")] {
		assert!(timing(&mut out, kind, NonZeroU32::MIN, Some(u64::MAX), None).is_err());
		assert_eq!(out, [42]);
		for duration in [None, Some(0), Some(u64::from(u32::MAX)), Some(u64::MAX - 1)] {
			let mut encoded = Vec::new();
			timing(&mut encoded, kind, NonZeroU32::MIN, duration, None).unwrap();
			let bytes = body(&encoded);
			let header = api::timing(kind, bytes).unwrap();
			assert_eq!(header.duration, duration);
			match &kind.to_be_bytes() {
				b"mdhd" => assert_eq!(header.language, 0x55c4),
				b"tkhd" => assert_eq!(bytes[3] & 3, 3),
				b"mvhd" => assert_eq!(&bytes[32..38], &[0, 1, 0, 0, 1, 0]),
				_ => unreachable!(),
			}
			let mut bad = bytes.to_vec();
			bad[0] = 2;
			assert!(api::timing(kind, &bad).is_err());
		}
	}
	for language in ["", "en", "ENG", "e2g", "engg", "éa"] {
		assert!(timing(&mut out, id(b"mdhd"), NonZeroU32::MIN, None, Some(language)).is_err());
		assert_eq!(out, [42]);
	}
	assert!(nul_terminated(&mut out, "a\0b").is_err());
	assert_eq!(out, [42]);
	nul_terminated(&mut out, "abc").unwrap();
	assert_eq!(&out, b"*abc\0");
}

#[test]
fn seeded_sample_entry_round_trips() {
	let mut seed = 0x0d15ea5eu32;
	for n in 0..128 {
		let bytes: Vec<_> = (0..n)
			.map(|_| {
				seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
				seed.to_be_bytes()[0]
			})
			.collect();
		let mut visual = vec![0; 78];
		visual[7] = 1;
		visual[24..28].copy_from_slice(&[5, 0, 2, 208]);
		let spatial = boxed(b"zzzz", &bytes);
		append(&mut visual, id(b"st3d"), &[0, 0, 0, 0, 1]).unwrap();
		append(&mut visual, id(b"sv3d"), &spatial).unwrap();
		append(&mut visual, id(b"colr"), b"profopaque").unwrap();
		append(&mut visual, id(b"colr"), b"nclx\0\x01\0\x01\0\x01\x81").unwrap();
		append(&mut visual, id(b"pasp"), &words(&[4, 3])).unwrap();
		append(&mut visual, id(b"avcC"), &bytes).unwrap();
		let mut stsd = words(&[0, 3]);
		append(&mut stsd, id(b"avc1"), &visual).unwrap();
		append(&mut stsd, id(b"tmcd"), &bytes).unwrap();
		stsd.extend_from_slice(b"\0\0\0\x01dvh1");
		stsd.extend_from_slice(&(16 + u64::try_from(n).unwrap()).to_be_bytes());
		stsd.extend_from_slice(&bytes);
		let before = entries(api::descriptions(&stsd).unwrap().1, 0)
			.collect::<Result<Vec<_>>>()
			.unwrap();
		let v = before[0].visual.unwrap();
		assert_eq!(
			(v.width, v.height, v.full_range, v.pasp),
			(1280, 720, Some(true), Some((4, 3)))
		);
		assert_eq!(v.st3d, Some([0, 0, 0, 0, 1].as_slice()));
		assert_eq!(v.sv3d, Some(spatial.as_slice()));
		assert_eq!(before[0].config, Some(bytes.as_slice()));
		let mut after = words(&[0, 3]);
		for &sample in &before {
			entry(&mut after, sample).unwrap();
		}
		assert_eq!(after, stsd);
		assert_eq!(
			entries(api::descriptions(&after).unwrap().1, 0)
				.collect::<Result<Vec<_>>>()
				.unwrap(),
			before
		);
		after[7] = 4;
		assert!(api::descriptions(&after).is_err());
		after[7] = 3;
		after[0] = 2;
		assert!(api::descriptions(&after).is_err());
	}
}

#[test]
fn upstream_initialization_segments() {
	// Upstream clipped this file four bytes into the next mdat header.
	// Preserve the clip and check its complete prefix and truncation separately.
	let esds = include_bytes!("../tests/data/esds.mp4");
	assert_eq!(Init::parse(esds).unwrap_err(), Error::Eof);
	let complete = &esds[..esds.len() - 4];
	for (file, kind, width) in [
		(include_bytes!("../tests/data/h264.mp4").as_slice(), b"avc1", 1280),
		(include_bytes!("../tests/data/av1.mp4").as_slice(), b"av01", 1920),
		(include_bytes!("../tests/data/hevc.mp4").as_slice(), b"hev1", 1920),
		(include_bytes!("../tests/data/vp9.mp4").as_slice(), b"vp09", 320),
		(include_bytes!("../tests/data/flac.mp4").as_slice(), b"fLaC", 0),
		(complete, b"avc1", 1280),
	] {
		let init = Init::parse(file).unwrap_or_else(|e| panic!("{kind:?} {e:?}"));
		let tracks = init.tracks().collect::<Result<Vec<_>>>().unwrap();
		let first = tracks[0].entries().next().unwrap().unwrap();
		assert_eq!(first.kind.as_bytes(), *kind);
		assert_eq!(first.visual.map_or(0, |v| v.width), width);
		assert!(!first.config.unwrap().is_empty());
		for track in &tracks {
			for item in track.entries() {
				let item = item.unwrap();
				let mut out = Vec::new();
				entry(&mut out, item).unwrap();
				assert_eq!(entries(&out, 0).next().unwrap().unwrap(), item);
			}
		}
		for d in init.defaults() {
			assert!(tracks.iter().any(|t| t.id == d.as_ref().unwrap().id));
		}
	}
	let init = Init::parse(complete).unwrap();
	let audio = init
		.tracks()
		.nth(1)
		.unwrap()
		.unwrap()
		.entries()
		.next()
		.unwrap()
		.unwrap();
	assert_eq!(audio.config, Some([0x12, 0x10, 0x56, 0xe5, 0].as_slice()));
	assert_eq!(audio.audio.unwrap().sample_rate(), 44100.0);
	assert_eq!(
		audio.audio.unwrap().esds,
		Some(Esds {
			object_type_indication: 0x40,
			max_bitrate: 128_000,
			avg_bitrate: 128_000,
		})
	);
}

#[test]
fn quicktime_language_words_and_repeating_edits() {
	// v0 creation time, modification time, timescale, duration, language, reserved
	for code in [0u16, 0x7fff] {
		let mut mdhd = words(&[0, 0, 0, 1000, 42]);
		mdhd.extend_from_slice(&code.to_be_bytes());
		mdhd.extend_from_slice(&[0; 2]);
		let t = api::timing(id(b"mdhd"), &mdhd).unwrap();
		assert_eq!((t.value, t.duration, t.language), (1000, Some(42), code));
	}
	let edit = words(&[(1 << 24) | 1, 1, 0, 9, 0, 0, 0x10000]);
	assert_eq!(api::table(id(b"elst"), &edit).unwrap().flags, 1);
	assert_eq!(
		ElstView::new(&edit).unwrap().iter().next().unwrap().unwrap(),
		(9, 0, 1, 0)
	);
	assert!(ElstView::new(&words(&[2, 0])).is_err());
}

#[test]
fn handler_name_may_be_a_quicktime_counted_string() {
	let file = include_bytes!("../tests/data/h264.mp4");
	let at = file.windows(4).position(|w| w == b"hdlr").unwrap();
	let size = usize::try_from(u32::from_be_bytes(file[at - 4..at].try_into().unwrap())).unwrap();
	// Past the box type, version, pre-defined, handler and reserved fields.
	let name = at + 28..at - 4 + size;
	let count = u8::try_from(name.len() - 1).unwrap();
	let mut counted = file.to_vec();
	counted[name.clone()].fill(b'x');
	counted[name.start] = count;
	let track = Init::parse(&counted).unwrap().tracks().next().unwrap().unwrap();
	assert_eq!(track.handler.as_bytes(), *b"vide");
}

#[test]
fn fmp4_demux_streams_borrowed_samples() {
	use crate::fmp4::{Demux, Event, Input, Limits, Mux, Run};
	let samples = [Input::new(b"abc", 1, 0), Input::new(b"de", 1, 0)];
	let mut encoded = Vec::new();
	Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 1024,
	})
	.fragment(Run::new(1, 1, 0, RunFlags::Inherited), &samples, |chunk| {
		encoded.extend_from_slice(chunk)
	})
	.unwrap();
	let mut demux = Demux::new();
	let mut fragments = 0;
	let mut starts = 0;
	let mut bytes = 0;
	let mut ends = 0;
	for byte in &encoded {
		demux
			.push(core::slice::from_ref(byte), |event| match event {
				Event::Fragment(_) => fragments += 1,
				Event::Start(_) => starts += 1,
				Event::Data(data) => bytes += data.len(),
				Event::End => ends += 1,
				Event::Init(_) => {}
			})
			.unwrap();
	}
	demux.finish().unwrap();
	assert_eq!((fragments, starts, bytes, ends), (1, 2, 5, 2));
}

#[test]
fn fmp4_timed_text_is_bounded_and_framed() {
	use crate::fmp4::text::{Cue, validate_stpp, validate_wvtt, write_wvtt};
	let mut sample = Vec::new();
	write_wvtt(
		&[Cue {
			id: Some("cue-1"),
			settings: Some("align:center"),
			origin: Some("00:00:01.000"),
			text: "hello",
		}],
		&mut sample,
	)
	.unwrap();
	assert_eq!(&sample[4..8], b"vttc");
	validate_wvtt(&sample).unwrap();
	let mut empty = Vec::new();
	write_wvtt(&[], &mut empty).unwrap();
	assert_eq!(&empty[4..8], b"vtte");
	validate_wvtt(&empty).unwrap();
	let comments = boxed(b"vtta", b"comment");
	validate_wvtt(&comments).unwrap();
	assert!(crate::fmp4::text::read_wvtt(&sample).unwrap()[0].id == Some("cue-1"));
	let mut duplicate = sample.clone();
	duplicate.extend_from_slice(&sample);
	assert!(validate_wvtt(&duplicate).is_ok());
	let mut bad = sample.clone();
	bad.extend_from_slice(&boxed(b"payl", b"again"));
	assert!(validate_wvtt(&bad).is_err());
	let mut atomic = vec![7];
	assert!(
		write_wvtt(
			&[
				Cue {
					id: None,
					settings: None,
					origin: None,
					text: "ok"
				},
				Cue {
					id: None,
					settings: Some("bad\0settings"),
					origin: None,
					text: "no"
				},
			],
			&mut atomic,
		)
		.is_err()
	);
	assert_eq!(atomic, [7]);
	assert_eq!(
		validate_stpp(b"<tt xmlns=\"http://www.w3.org/ns/ttml\"/>")
			.unwrap()
			.len(),
		39
	);
	assert!(validate_stpp(b"bad\0xml").is_err());
}

#[test]
fn fmp4_init_synthesis_round_trips_inspection() {
	use crate::fmp4::{Brands, InitTrack, Mux};
	let mut entry = vec![0; 78];
	entry[7] = 1;
	entry.extend_from_slice(&[0, 0, 0, 9]);
	entry.extend_from_slice(b"avcC");
	entry.push(1);
	let track = InitTrack {
		id: NonZeroU32::MIN,
		timescale: NonZeroU32::new(90_000).unwrap(),
		kind: crate::fmp4::TrackKind::Video {
			width: 320,
			height: 180,
		},
		entry_kind: FourCC::new(*b"avc1"),
		entry_body: &entry,
		duration: 0,
		size: 0,
		flags: 0,
		media_start: None,
	};
	let mut init = Vec::new();
	Mux::init(
		Brands {
			major: FourCC::new(*b"isom"),
			minor: 0x01020304,
			compatible: &[FourCC::new(*b"iso6"), FourCC::new(*b"cmfc")],
		},
		&[track],
		|chunk| init.extend_from_slice(chunk),
	)
	.unwrap();
	assert_eq!(body(&init), b"isom\x01\x02\x03\x04iso6cmfc");
	let parsed = Init::parse(&init).unwrap();
	let parsed_track = parsed.tracks().next().unwrap().unwrap();
	assert_eq!((parsed_track.id, parsed_track.timescale), (1, 90_000));
	assert_eq!(parsed_track.language, 0x55c4);
	assert_eq!(parsed_track.volume, 0);
	assert_eq!(parsed_track.matrix, [65536, 0, 0, 0, 65536, 0, 0, 0, 0x40000000]);
	assert!(!parsed_track.encoded().is_empty());
	let tkhd_at = init.windows(4).position(|window| window == b"tkhd").unwrap();
	let tkhd = api::next_box(&init[tkhd_at - 4..], None).unwrap().unwrap();
	assert_eq!(api::timing(id(b"tkhd"), tkhd.body).unwrap().duration, None);
	let entry = parsed_track.entries().next().unwrap().unwrap();
	assert_eq!(entry.kind.as_bytes(), *b"avc1");
	assert_eq!(entry.encoded().get(4..8), Some(b"avc1".as_slice()));
}

#[test]
fn tkhd_layout_reads_volume_after_alternate_group() {
	let mut tkhd = vec![0; 76];
	tkhd[34..36].copy_from_slice(&1u16.to_be_bytes());
	tkhd[36..38].copy_from_slice(&0x0100u16.to_be_bytes());
	assert_eq!(api::tkhd_layout(&tkhd).unwrap().0, 0x0100);
}

const ISOM: fmp4::Brands<'static> = fmp4::Brands {
	major: FourCC::new(*b"isom"),
	minor: 0,
	compatible: &[],
};

fn video_init(media_start: Option<u64>, duration: u32, size: u32, flags: u32) -> Vec<u8> {
	use crate::fmp4::{InitTrack, Mux, TrackKind};
	let mut entry = vec![0; 78];
	entry[7] = 1;
	entry.extend_from_slice(&[0, 0, 0, 9]);
	entry.extend_from_slice(b"avcC");
	entry.push(1);
	let track = InitTrack {
		id: NonZeroU32::MIN,
		timescale: NonZeroU32::new(90_000).unwrap(),
		kind: TrackKind::Video {
			width: 320,
			height: 180,
		},
		entry_kind: FourCC::new(*b"avc1"),
		entry_body: &entry,
		duration,
		size,
		flags,
		media_start,
	};
	let mut init = Vec::new();
	Mux::init(ISOM, &[track], |chunk| init.extend_from_slice(chunk)).unwrap();
	init
}

#[test]
fn fmp4_mux_defaults_and_empty_fragment_metadata() {
	use crate::fmp4::{Input, Limits, Mux, Run};
	let mux = Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 10,
	});
	let sample = Input::new(b"abc", 1, 0);
	let mut fragment = Vec::new();
	mux.fragment(Run::new(1, 1, 0, RunFlags::Inherited), &[sample], |chunk| {
		fragment.extend_from_slice(chunk)
	})
	.unwrap();
	let track = Fragment::parse(&fragment).unwrap().tracks().next().unwrap().unwrap();
	assert_eq!(
		(
			track.defaults.description,
			track.defaults.duration,
			track.defaults.size,
			track.defaults.flags
		),
		(None, None, None, None)
	);
	assert!(
		mux.fragment(Run::new(1, 1, 0, RunFlags::First(1)), &[], |_| panic!("partial output"),)
			.is_err()
	);
	let mut empty = Vec::new();
	mux.fragment(Run::new(1, 2, 1, RunFlags::Inherited), &[], |chunk| {
		empty.extend_from_slice(chunk)
	})
	.unwrap();
	let empty_track = Fragment::parse(&empty).unwrap().tracks().next().unwrap().unwrap();
	assert!(empty_track.duration_is_empty);
	assert_eq!(empty_track.sample_count, 0);
	let combined = [fragment, empty].concat();
	assert_eq!(Fragment::iter(&combined).count(), 2);
}

#[test]
fn fmp4_demux_skips_unknown_boxes_and_applies_edit_start() {
	use crate::fmp4::{Demux, Event, Input, Limits, Mux, Run};
	let init = video_init(Some(10), 1, 3, 0);
	let sample = Input::new(b"abc", 1, 0);
	let mut fragment = Vec::new();
	Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 10,
	})
	.fragment(Run::new(1, 1, 10, RunFlags::Inherited), &[sample], |chunk| {
		fragment.extend_from_slice(chunk)
	})
	.unwrap();
	let mut bytes = [init, fragment].concat();
	bytes.extend_from_slice(&boxed(b"free", &vec![0; 2 * 1024 * 1024 + 1]));
	bytes.extend_from_slice(b"\0\0\0\0free");
	let mut demux = Demux::new();
	let mut seen = None;
	demux
		.push(&bytes, |event| {
			if let Event::Start(sample) = event {
				seen = Some(sample);
			}
		})
		.unwrap();
	demux.finish().unwrap();
	assert_eq!(seen.unwrap().presentation, Some(0));
}

#[test]
fn fmp4_text_track_streams_with_video() {
	use crate::fmp4::text::{Cue, write_wvtt};
	use crate::fmp4::{Demux, Event, InitTrack, Input, Limits, Mux, Run, TrackKind};
	let mut video_entry = vec![0; 78];
	video_entry[7] = 1;
	video_entry.extend_from_slice(&[0, 0, 0, 9]);
	video_entry.extend_from_slice(b"avcC");
	video_entry.push(1);
	let mut text_body = [0; 8];
	text_body[7] = 1;
	let video = InitTrack {
		id: NonZeroU32::MIN,
		timescale: NonZeroU32::new(90_000).unwrap(),
		kind: TrackKind::Video {
			width: 320,
			height: 180,
		},
		entry_kind: FourCC::new(*b"avc1"),
		entry_body: &video_entry,
		duration: 1,
		size: 3,
		flags: 0,
		media_start: None,
	};
	let text = InitTrack {
		id: NonZeroU32::new(2).unwrap(),
		timescale: NonZeroU32::new(1_000).unwrap(),
		kind: TrackKind::Text,
		entry_kind: FourCC::new(*b"wvtt"),
		entry_body: &text_body,
		duration: 1,
		size: 1,
		flags: 0,
		media_start: None,
	};
	let mut init = Vec::new();
	Mux::init(ISOM, &[video, text], |chunk| init.extend_from_slice(chunk)).unwrap();
	let nmhd = init.windows(4).position(|window| window == b"nmhd").unwrap();
	assert_eq!(u32::from_be_bytes(init[nmhd - 4..nmhd].try_into().unwrap()), 12);
	let stpp = InitTrack {
		entry_kind: FourCC::new(*b"stpp"),
		id: NonZeroU32::new(3).unwrap(),
		..text
	};
	let mut stpp_init = Vec::new();
	Mux::init(ISOM, &[stpp], |chunk| stpp_init.extend_from_slice(chunk)).unwrap();
	let sthd = stpp_init.windows(4).position(|window| window == b"sthd").unwrap();
	assert_eq!(u32::from_be_bytes(stpp_init[sthd - 4..sthd].try_into().unwrap()), 12);
	let sample = Input::new(b"abc", 1, 0);
	let mut fragment = Vec::new();
	Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 10,
	})
	.fragment(Run::new(1, 1, 0, RunFlags::Inherited), &[sample], |chunk| {
		fragment.extend_from_slice(chunk)
	})
	.unwrap();
	let mut cue = Vec::new();
	write_wvtt(
		&[Cue {
			id: None,
			settings: None,
			origin: None,
			text: "hello",
		}],
		&mut cue,
	)
	.unwrap();
	let text_sample = Input::new(&cue, 1, 0);
	let mut text_fragment = Vec::new();
	Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 1024,
	})
	.fragment(Run::new(2, 2, 0, RunFlags::Inherited), &[text_sample], |chunk| {
		text_fragment.extend_from_slice(chunk)
	})
	.unwrap();
	let mut demux = Demux::new();
	let mut starts = 0;
	demux
		.push(&[init, fragment, text_fragment].concat(), |event| {
			if matches!(event, Event::Start(_)) {
				starts += 1;
			}
		})
		.unwrap();
	demux.finish().unwrap();
	assert_eq!(starts, 2);
}

#[test]
fn fmp4_limits_and_bad_sample_ranges_fail() {
	use crate::fmp4::{Demux, Input, Limits, Mux, Run};
	let sample = Input::new(b"abc", 1, 0);
	let mut encoded = Vec::new();
	Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 10,
	})
	.fragment(Run::new(1, 1, 0, RunFlags::Inherited), &[sample], |chunk| {
		encoded.extend_from_slice(chunk)
	})
	.unwrap();
	let mut limited = Demux::with_limits(Limits {
		metadata: 1024,
		samples: 10,
		media: 2,
	});
	assert!(limited.push(&encoded, |_| {}).is_err());
	let mut metadata_limited = Demux::with_limits(Limits {
		metadata: 1,
		samples: 10,
		media: 10,
	});
	assert!(metadata_limited.push(&encoded, |_| {}).is_err());
	let mut samples_limited = Demux::with_limits(Limits {
		metadata: 1024,
		samples: 0,
		media: 10,
	});
	assert!(samples_limited.push(&encoded, |_| {}).is_err());
	let trun = encoded.windows(4).position(|window| window == b"trun").unwrap();
	encoded[trun + 12..trun + 16].copy_from_slice(&i32::MAX.to_be_bytes());
	let mut bad = Demux::new();
	assert!(bad.push(&encoded, |_| {}).is_err());
	assert_eq!(bad.finish(), Err(Error::State));
}

#[test]
fn fmp4_skips_text_only_fragments_and_continues_video() {
	use crate::fmp4::{Demux, Event, Input, Limits, Mux, Run};
	let init = video_init(None, 1, 3, 0);
	let mux = Mux::new(Limits {
		metadata: 1024,
		samples: 10,
		media: 10,
	});
	let sample = Input::new(b"abc", 1, 0);
	let mut text = Vec::new();
	mux.fragment(Run::new(2, 1, 0, RunFlags::Inherited), &[sample], |chunk| {
		text.extend_from_slice(chunk)
	})
	.unwrap();
	let mut video_a = Vec::new();
	mux.fragment(Run::new(1, 2, 0, RunFlags::Inherited), &[sample], |chunk| {
		video_a.extend_from_slice(chunk)
	})
	.unwrap();
	let mut video_b = Vec::new();
	mux.fragment(Run::new(1, 3, 1, RunFlags::Inherited), &[sample], |chunk| {
		video_b.extend_from_slice(chunk)
	})
	.unwrap();
	let mut demux = Demux::new();
	let mut starts = 0;
	demux
		.push(&[init, video_a, text, video_b].concat(), |event| {
			if matches!(event, Event::Start(_)) {
				starts += 1;
			}
		})
		.unwrap();
	demux.finish().unwrap();
	assert_eq!(starts, 2);
}

#[test]
fn fmp4_reader_errors_are_terminal() {
	use fmp4::{Demux, Limits, Run, Stream};

	let limits = Limits {
		metadata: 128,
		samples: 4,
		media: 128,
	};
	let defaults = Run::new(1, 1, 0, RunFlags::Inherited).defaults;
	let invalid = Defaults { id: 0, ..defaults };
	let mdat = boxed(b"mdat", b"");
	let missing = Error::Missing(FourCC::new(*b"moof"));
	let bad_id = Error::Invalid(FourCC::new(*b"tfhd"));
	let valid = boxed(b"free", b"");
	for from_defaults in [false, true] {
		let mut stream = Stream::new(limits);
		if from_defaults {
			assert_eq!(stream.set_defaults(invalid), Err(bad_id.clone()));
		} else {
			assert_eq!(stream.step(&mdat), Err(missing.clone()));
		}
		assert_eq!(stream.step(&valid), Err(Error::State));
		assert_eq!(stream.set_defaults(defaults), Err(Error::State));
		assert_eq!(stream.finish(), Err(Error::State));

		for mut demux in [Demux::new(), Demux::standalone(limits)] {
			if from_defaults {
				assert_eq!(demux.set_defaults(invalid), Err(bad_id.clone()));
			} else {
				assert_eq!(demux.push(&mdat, |_| panic!()), Err(missing.clone()));
			}
			assert_eq!(demux.push(&[], |_| panic!()), Err(Error::State));
			assert_eq!(demux.push(&valid, |_| panic!()), Err(Error::State));
			assert_eq!(demux.set_defaults(defaults), Err(Error::State));
			assert_eq!(demux.finish(), Err(Error::State));
		}
	}
}

#[test]
fn fmp4_demux_metadata_inspection_errors_are_terminal() {
	use fmp4::Demux;
	// The stream engine does not inspect chapter lists. Only the Rust
	// event adapter checks for duplicates inside udta.
	let init = video_init(None, 1, 1, 0);
	let mut moov = boxes::required(&init, None, b"moov").unwrap().to_vec();
	moov.extend(boxed(b"udta", &boxed(b"chpl", &[]).repeat(2)));
	let mut reader = Demux::new();
	assert_eq!(
		reader.push(&boxed(b"moov", &moov), |_| panic!()),
		Err(Error::Duplicate(FourCC::new(*b"chpl")))
	);
	assert_eq!(reader.push(&init, |_| panic!()), Err(Error::State));
	assert_eq!(reader.finish(), Err(Error::State));
}

#[test]
fn fmp4_stream_signals_borrow_metadata() {
	use fmp4::{Input, Limits, Mux, Run, Signal, Stream};
	let init = video_init(None, 1, 1, 0);
	let limits = Limits {
		metadata: init.len(),
		samples: 1,
		media: 1,
	};
	let mut fragment = Vec::new();
	Mux::new(limits)
		.fragment(
			Run::new(1, 1, 0, RunFlags::Inherited),
			&[Input::new(b"x", 1, 0)],
			|part| fragment.extend(part),
		)
		.unwrap();
	let mut stream = Stream::new(limits);
	let mut seen = Vec::new();
	for mut input in [init.as_slice(), &fragment].concat().chunks(3) {
		while !input.is_empty() {
			let (used, signal) = stream.step(input).unwrap();
			match signal {
				Signal::More => {}
				Signal::Init(bytes) => {
					assert_eq!(bytes, boxes::required(&init, None, b"moov").unwrap());
					seen.push("init");
				}
				Signal::Fragment(bytes) => {
					assert_eq!(bytes, body(&fragment));
					seen.push("fragment");
				}
				Signal::Data { sample, bytes, end } => {
					assert_eq!(sample.unwrap().timescale, Some(90_000));
					assert!(end);
					assert_eq!(bytes, used);
					assert_eq!(&input[..used], b"x");
					seen.push("data");
				}
			}
			input = &input[used..];
		}
	}
	stream.finish().unwrap();
	assert_eq!(seen, ["init", "fragment", "data"]);
}

#[test]
fn webvtt_borrows_fields_in_any_order_and_skips_comments() {
	use crate::fmp4::text::{Cue, read_wvtt};
	let comment = boxed(b"vtta", b"comment");
	let payload = boxed(b"payl", "café".as_bytes());
	let mut sample = comment.clone();
	let mut expected = Vec::new();
	for mask in 0..8 {
		let mut body = payload.clone();
		if mask & 1 != 0 {
			body.extend(boxed(b"sttg", b"line:50%"));
		}
		if mask & 2 != 0 {
			body.extend(boxed(b"ctim", b"00:00:01.000"));
		}
		if mask & 4 != 0 {
			body.extend(boxed(b"iden", b""));
		}
		sample.extend(boxed(b"vttc", &body));
		sample.extend(&comment);
		expected.push(Cue {
			text: "café",
			settings: (mask & 1 != 0).then_some("line:50%"),
			origin: (mask & 2 != 0).then_some("00:00:01.000"),
			id: (mask & 4 != 0).then_some(""),
		});
	}
	let actual = read_wvtt(&sample).unwrap();
	assert_eq!(actual, expected);
	assert!(actual.iter().all(|c| sample.as_ptr_range().contains(&c.text.as_ptr())));
	for bad in [boxed(b"payl", &[0xff]), payload.repeat(2), boxed(b"iden", b"x")] {
		assert!(read_wvtt(&boxed(b"vttc", &bad)).is_err());
	}
}
