//! `mp4::Index` against files built box by box, encodes of FFmpeg, and an independent model.
//!
//! `faststart.mp4`, `bframes.mp4` and `hybrid.mp4` come from moq-mux, and `data/*.index` is what its
//! `mp4::Reader` listed for them at moq-dev/moq@3e41ecec56: track ID, offset, size, pts, dts, duration
//! and keyframe of each sample.
mod common;

use common::*;
use kodecs_mp4::{
	Error, Result,
	mp4::{Index, Indexer, Sample, Skip, UnsupportedEdit},
};

/// Index an `mdat` of `room` samples and then a `moov` with this track.
fn index(room: u32, track: &Track) -> Result<Vec<Sample>> {
	let file = [mdat(room), moov(1000, std::slice::from_ref(track), &[])].concat();
	Ok(Index::parse(&file)?.tracks.remove(0).samples)
}

fn pts(samples: &[Sample]) -> Vec<u64> {
	samples.iter().map(|sample| sample.pts).collect()
}

fn dts(samples: &[Sample]) -> Vec<i64> {
	samples.iter().map(|sample| sample.dts).collect()
}

fn offsets(samples: &[Sample]) -> Vec<u64> {
	samples.iter().map(|sample| sample.offset).collect()
}

#[test]
fn matches_moq_mux_on_its_fixtures() {
	for (file, expected) in [
		(
			include_bytes!("data/faststart.mp4").as_slice(),
			include_str!("data/faststart.index"),
		),
		(include_bytes!("data/bframes.mp4"), include_str!("data/bframes.index")),
		(include_bytes!("data/hybrid.mp4"), include_str!("data/hybrid.index")),
	] {
		let index = Index::parse(file).unwrap();
		assert!(index.skipped.is_empty());
		let mut lines = String::new();
		for track in &index.tracks {
			assert_eq!(track.unsupported_edit, None);
			assert!(track.entry().unwrap().config.is_some());
			for s in &track.samples {
				lines += &format!(
					"{} {} {} {} {} {} {}\n",
					track.id, s.offset, s.size, s.pts, s.dts, s.duration, s.keyframe
				);
			}
		}
		assert_eq!(lines, expected);
	}
}

#[test]
fn only_metadata_is_read() {
	let file = include_bytes!("data/faststart.mp4");
	let mut indexer = Indexer::new(u64::try_from(file.len()).unwrap());
	let mut read = 0;
	while let Some(range) = indexer.next_range() {
		assert!(!range.is_empty());
		let range = usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap();
		read += range.len();
		indexer.push(&file[range]).unwrap();
	}
	let index = indexer.finish().unwrap();
	let media: usize = index
		.tracks
		.iter()
		.flat_map(|track| &track.samples)
		.map(|sample| usize::try_from(sample.size).unwrap())
		.sum();
	assert!(read < file.len() - media, "{read} of {}", file.len());
}

#[test]
fn an_indexer_ends_with_its_first_error() {
	assert_eq!(Indexer::new(0).next_range(), None);
	assert_eq!(Indexer::new(100).finish().unwrap_err(), Error::Eof);
	let mut indexer = Indexer::new(100);
	assert_eq!(indexer.next_range(), Some(0..16));
	assert_eq!(indexer.push(&[0; 15]), Err(Error::Eof));
	assert_eq!(indexer.next_range(), None);
	assert_eq!(indexer.push(&[0; 16]), Err(Error::State));
	assert_eq!(indexer.push(&[]), Err(Error::State));
	assert_eq!(indexer.finish().unwrap_err(), Error::State);
	for file in [&[][..], b"\r\n", &mdat(1)] {
		assert_eq!(Index::parse(file).unwrap_err(), Error::Missing(kind(b"moov")));
	}
}

fn kind(bytes: &[u8; 4]) -> kodecs_mp4::FourCC {
	kodecs_mp4::FourCC::new(*bytes)
}

#[test]
fn edits_delay_and_trim() {
	let samples = index(10, &Track::audio(10).edits(&[(500, -1), (0, 200)])).unwrap();
	assert_eq!(pts(&samples), [500, 600, 700, 800, 900, 1000, 1100, 1200]);
	assert_eq!(samples[0].offset, 8 + 2 * u64::from(SIZE));
	assert_eq!(
		pts(&index(10, &Track::audio(10).edits(&[(300, 200)])).unwrap()),
		[0, 100, 200]
	);

	// What one shift can't express plays the media whole from its first edit's start.
	for (edits, left, unsupported) in [
		(
			vec![(300, 200, 0x10000), (300, 700, 0x10000)],
			8,
			UnsupportedEdit::Splice,
		),
		(vec![(300, 200, 0x20000)], 8, UnsupportedEdit::Rate),
		(vec![(300, 200, 0x18000)], 8, UnsupportedEdit::Rate),
		(vec![(300, -1, 0x10000)], 10, UnsupportedEdit::NoMedia),
	] {
		let track = Track {
			edits: Some(edits),
			..Track::audio(10)
		};
		let file = [mdat(10), moov(1000, &[track], &[])].concat();
		let track = Index::parse(&file).unwrap().tracks.remove(0);
		assert_eq!((track.samples.len(), track.unsupported_edit), (left, Some(unsupported)));
	}
	// A media time below -1 means nothing.
	assert_eq!(
		index(1, &Track::audio(1).edits(&[(0, -2)])),
		Err(Error::Invalid(kind(b"elst")))
	);
}

/// One tick of a movie that has 7000 a second lasts 6.86 of these samples' ticks. The end rounds up,
/// so the sample at 6 is kept.
#[test]
fn a_fractional_end_rounds_up() {
	let mut track = Track::audio(9).edits(&[(1, 0)]);
	track.timescale = 48_000;
	track.stts = vec![[9, 1]];
	let file = [mdat(9), moov(7000, &[track], &[])].concat();
	assert_eq!(
		pts(&Index::parse(&file).unwrap().tracks[0].samples),
		[0, 1, 2, 3, 4, 5, 6]
	);
}

/// An Opus decoder trims the pre-skip, so an edit of just that moves nothing, and one that starts
/// inside it delays the packets by the rest.
#[test]
fn opus_counts_its_pre_skip() {
	for (start, expected) in [
		(312, vec![0, 960, 1920]),
		(1272, vec![0, 960]),
		(100, vec![212, 1172, 2132]),
	] {
		let mut track = Track::audio(3).edits(&[(0, start)]);
		track.timescale = 48_000;
		track.stts = vec![[3, 960]];
		track.entries = vec![opus(312)];
		assert_eq!(pts(&index(3, &track).unwrap()), expected);
	}
	let mut track = Track::audio(1);
	track.entries = vec![boxed(b"Opus", &[words(&[0, 1]), vec![0; 20]].concat())];
	assert_eq!(index(1, &track), Err(Error::Invalid(kind(b"dOps"))));
}

#[test]
fn the_presentation_opens_at_a_keyframe() {
	let video = |edits: &[(u64, i64)]| index(10, &Track::video(10).keyframes(&[1, 6]).edits(edits)).unwrap();
	let samples = video(&[(0, 500)]);
	assert_eq!(pts(&samples), [0, 100, 200, 300, 400]);
	assert_eq!(samples[0].offset, 8 + 5 * u64::from(SIZE));
	// Between keyframes, it opens at the one before, which presents at the start.
	let samples = video(&[(0, 200)]);
	assert_eq!(pts(&samples), [0, 0, 0, 100, 200, 300, 400, 500, 600, 700]);
	assert_eq!((samples[0].offset, samples[0].dts), (8, -200));
	assert_eq!(pts(&video(&[(200, 200)])), [0, 0, 0, 100]);
	// An empty keyframe has nothing to decode against.
	let mut track = Track::video(3).keyframes(&[1, 3]);
	track.constant = None;
	track.sizes = vec![0, SIZE, SIZE];
	let samples = index(2, &track).unwrap();
	assert_eq!((pts(&samples), samples[0].keyframe), (vec![200], true));
}

#[test]
fn a_long_lead_in_opens_at_the_next_keyframe() {
	// The edit starts this many samples after the first keyframe, and the next one is 5 later.
	for (lead, expected) in [(1024, 1024 + 10), (1025, 5)] {
		let count = lead + 10;
		let track = Track::video(count).keyframes(&[1, lead + 6]);
		let samples = index(count, &track.edits(&[(0, i64::from(lead) * 100)])).unwrap();
		assert_eq!(samples.len(), expected);
		assert!(samples[0].keyframe);
	}
}

#[test]
fn composition_offsets() {
	// QuickTime writes negative offsets in version 0, its only one.
	for version in [0, 1] {
		let track = Track::audio(4).compositions(version, &[200, 200, -100, -100]);
		assert_eq!(pts(&index(4, &track).unwrap()), [200, 300, 100, 200]);
		let samples = index(4, &track.edits(&[(0, 100)])).unwrap();
		assert_eq!(
			(pts(&samples), dts(&samples)),
			(vec![100, 200, 0, 100], vec![-100, 0, 100, 200])
		);
		// A time before zero precedes the presentation.
		let track = Track::audio(2).compositions(version, &[-100, -100]);
		assert_eq!(pts(&index(2, &track).unwrap()), [0]);
	}
}

/// Six pictures 40 ms apart, of which the first and the last are keyframes. The one at 120 ms decodes
/// before the B-frames at 40 and 80 ms, which reference it.
#[test]
fn b_frames_before_the_end_keep_their_reference() {
	for (start, expected) in [(0, vec![0, 120, 40, 80]), (40, vec![0, 80, 0, 40])] {
		let mut track = Track::video(6)
			.keyframes(&[1, 6])
			.compositions(1, &[0, 80, -40, -40, 80, -40])
			.edits(&[(100 - start, i64::try_from(start).unwrap())]);
		track.stts = vec![[6, 40]];
		assert_eq!(pts(&index(6, &track).unwrap()), expected);
	}
	// Leading pictures of an open GOP, whose keyframe is past the end.
	let mut track = Track::video(5)
		.keyframes(&[1, 3])
		.compositions(1, &[0, 0, 200, -100, -100])
		.edits(&[(400, 0)]);
	track.stts = vec![[5, 100]];
	assert_eq!(pts(&index(5, &track).unwrap()), [0, 100, 400, 200, 300]);
	// As many as a decoder reorders, and no more.
	for (past, expected) in [(16, 18), (17, 1)] {
		let mut offsets = vec![0];
		offsets.extend(vec![10_000; past]);
		offsets.push(-1000);
		let count = u32::try_from(offsets.len()).unwrap();
		let mut track = Track::video(count)
			.keyframes(&[1])
			.compositions(1, &offsets)
			.edits(&[(1000, 0)]);
		track.stts = vec![[count, 100]];
		assert_eq!(index(count, &track).unwrap().len(), expected);
	}
}

#[test]
fn sync_samples() {
	let keyframes = |track| -> Vec<bool> { index(3, &track).unwrap().iter().map(|sample| sample.keyframe).collect() };
	assert_eq!(keyframes(Track::video(3)), [true; 3]);
	assert_eq!(keyframes(Track::video(3).keyframes(&[1, 3])), [true, false, true]);
	assert_eq!(keyframes(Track::audio(3).keyframes(&[1])), [true; 3]);
	assert!(index(3, &Track::video(3).keyframes(&[])).unwrap().is_empty());
	for numbers in [&[0, 1][..], &[3, 1]] {
		let result = index(3, &Track::video(3).keyframes(numbers));
		assert!(matches!(result, Err(Error::InvalidSampleTable(_))), "{result:?}");
	}
}

/// Chunks of 1, 1 and 2 samples, by a table whose last row is for all chunks after it.
#[test]
fn chunks_place_the_samples() {
	for is_wide in [false, true] {
		let mut track = Track::audio(5);
		track.stsc = vec![[1, 1, 1], [3, 2, 0], [5, 9, 1]];
		track.chunks = Some(vec![38, 8, 18, 48]);
		track.constant = Some((5, 6));
		track.stts = vec![[6, 100]];
		track.is_wide = is_wide;
		assert_eq!(offsets(&index(6, &track).unwrap()), [38, 8, 18, 23, 48, 53]);
		track.stsc[1][0] = 1;
		assert!(matches!(index(6, &track), Err(Error::InvalidSampleTable(_))));
	}
}

#[test]
fn disagreeing_tables_are_refused() {
	type Change = fn(&mut Track);
	let changes: [(&str, Change); 13] = [
		("fewer durations", |t| t.stts = vec![[2, 100]]),
		("more durations", |t| t.stts = vec![[4, 100]]),
		("durations past 32 bits", |t| t.stts = vec![[u32::MAX, 100], [4, 100]]),
		("fewer compositions", |t| t.ctts = Some((0, vec![[2, 0]]))),
		("another description", |t| t.stsc = vec![[1, 3, 2]]),
		("fewer in the chunks", |t| t.stsc = vec![[1, 2, 1]]),
		("more in the chunks", |t| t.stsc = vec![[1, 4, 1]]),
		("more in a later chunk", |t| t.chunks = Some(vec![8, 8])),
		("no rows for the chunks", |t| t.stsc = vec![]),
		("chunks from the second", |t| t.stsc = vec![[2, 3, 1]]),
		("chunks from zero", |t| t.stsc = vec![[0, 3, 1]]),
		("no chunks", |t| t.chunks = Some(vec![])),
		("no chunk offsets", |t| t.chunks = None),
	];
	for (name, change) in changes {
		let mut track = Track::audio(3);
		change(&mut track);
		let result = index(5, &track);
		assert!(
			matches!(result, Err(Error::InvalidSampleTable(_))),
			"{name}: {result:?}"
		);
	}
	// The last chunks' rows multiply past 64 bits.
	let mut track = Track::audio(3);
	track.stsc = vec![[1, u32::MAX, 1]];
	assert!(index(5, &track).is_err());
	// More composition offsets than samples are harmless, as are empty tables without chunks.
	assert_eq!(index(3, &Track::audio(3).compositions(0, &[0; 4])).unwrap().len(), 3);
	let mut track = Track::audio(0);
	track.stsc.clear();
	track.chunks = None;
	assert!(index(0, &track).unwrap().is_empty());
}

#[test]
fn unsupported_and_ambiguous_tables_are_named() {
	let mut track = Track::audio(1);
	track.constant = None;
	assert!(matches!(index(1, &track), Err(Error::InvalidSampleTable(_))));
	track.extra = boxed(b"stz2", &words(&[0, 8, 1, 10 << 24]));
	assert_eq!(index(1, &track), Err(Error::Unsupported(kind(b"stz2"))));
	let mut track = Track::audio(1);
	track.extra = table(b"co64", 0, &[[0, 8]]);
	assert_eq!(index(1, &track), Err(Error::Invalid(kind(b"co64"))));
}

#[test]
fn tables_past_the_file_are_refused() {
	let mut track = Track::audio(3);
	track.constant = Some((SIZE, u32::MAX));
	// Even when the other tables disagree, report the impossible count.
	assert_eq!(index(3, &track), Err(Error::TooManyFileSamples(u64::from(u32::MAX))));
	track.stts = vec![[u32::MAX, 1]];
	track.stsc = vec![[1, u32::MAX, 1]];
	assert_eq!(index(3, &track), Err(Error::TooManyFileSamples(u64::from(u32::MAX))));
	// The tracks share the budget: this one alone would fit.
	let mut track = Track::audio(2000);
	track.constant = Some((1, 2000));
	let tracks: Vec<_> = (1..=3).map(|id| Track { id, ..track.clone() }).collect();
	let one = [mdat(200), moov(1000, &tracks[..1], &[])].concat();
	assert_eq!(Index::parse(&one).unwrap().tracks[0].samples.len(), 2000);
	let many = [mdat(200), moov(1000, &tracks, &[])].concat();
	assert!(many.len() < 3 * 2000);
	assert_eq!(Index::parse(&many).unwrap_err(), Error::TooManyFileSamples(2000));

	for offset in [1 << 30, u64::MAX, u64::MAX - 5, 7, 8 + 21] {
		let mut track = Track::audio(1);
		track.is_wide = true;
		track.chunks = Some(vec![offset]);
		assert_eq!(index(3, &track), Err(Error::SampleOutsideMedia { offset, size: SIZE }));
	}
	// One past the edit's end presents nothing, but has to be in the file all the same.
	let track = Track::audio(3).edits(&[(100, 0)]);
	assert_eq!(pts(&index(3, &track).unwrap()), [0]);
	assert!(matches!(index(2, &track), Err(Error::SampleOutsideMedia { .. })));
}

#[test]
fn samples_lie_within_one_mdat() {
	let mut track = Track::audio(2);
	track.stsc = vec![[1, 1, 1]];
	for (second, ok) in [(36, true), (24, false), (31, false)] {
		track.chunks = Some(vec![8, second]);
		let file = [mdat(2), mdat(2), moov(1000, &[track.clone()], &[])].concat();
		assert_eq!(Index::parse(&file).is_ok(), ok, "{second}");
	}
	let file = [boxed(b"free", &[0; 30]), moov(1000, &[Track::audio(2)], &[])].concat();
	assert!(matches!(Index::parse(&file), Err(Error::SampleOutsideMedia { .. })));
	// An mdat that was cut short has the samples before the cut.
	let mut track = Track::audio(3);
	track.chunks = Some(vec![
		u64::try_from(moov(1000, &[track.clone()], &[]).len()).unwrap() + 8,
	]);
	let mut file = [moov(1000, &[track], &[]), mdat(4)].concat();
	file.truncate(file.len() - 10);
	assert_eq!(Index::parse(&file).unwrap().tracks[0].samples.len(), 3);
	file.truncate(file.len() - 1);
	assert!(matches!(Index::parse(&file), Err(Error::SampleOutsideMedia { .. })));
}

#[test]
fn boxes_end_with_the_file() {
	let file = [mdat(3), moov(1000, &[Track::audio(3)], &[])].concat();
	let with = |tail: &[u8]| Index::parse(&[&file[..], tail].concat()).map(|it| it.tracks[0].samples.len());
	for tail in [
		&b"\r\n"[..],
		&[0; 7],
		b"\0\0\x01\0free..",
		b"\0\0\0\x01free\0\0",
		b"\0\0\0\0free",
	] {
		assert_eq!(with(tail), Ok(3), "{tail:?}");
	}
	assert_eq!(with(b"\0\0\x01\0moof\0\0"), Err(Error::Truncated(kind(b"moof"))));
	assert_eq!(with(b"\0\0\0\x01moof\0\0"), Err(Error::Truncated(kind(b"moof"))));
	assert_eq!(
		with(b"\0\0\0\x01moof\xff\xff\xff\xff\xff\xff\xff\xff"),
		Err(Error::Truncated(kind(b"moof")))
	);
	assert_eq!(with(b"\0\0\0\x07free"), Err(Error::Invalid(kind(b"free"))));
	assert_eq!(with(&file[mdat(3).len()..]), Err(Error::Duplicate(kind(b"moov"))));
	// A box with a 64-bit size, whose mdat starts 16 bytes in.
	let mut track = Track::audio(3);
	track.chunks = Some(vec![16]);
	let wide = [
		&b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x2e"[..],
		&[0; 30],
		&moov(1000, &[track], &[]),
	]
	.concat();
	assert_eq!(Index::parse(&wide).unwrap().tracks[0].samples.len(), 3);
}

/// A file past 4 GiB, of which only the described bytes exist.
#[test]
fn offsets_past_32_bits() {
	let media = 5u64 << 30;
	let mut track = Track::audio(1);
	track.is_wide = true;
	track.chunks = Some(vec![16 + media - u64::from(SIZE)]);
	let moov = moov(1000, &[track], &[]);
	let mdat = [&b"\0\0\0\x01mdat"[..], &(16 + media).to_be_bytes()].concat();
	let end = 16 + media;
	let mut indexer = Indexer::new(end + u64::try_from(moov.len()).unwrap());
	while let Some(range) = indexer.next_range() {
		let (data, base) = if range.start < end { (&mdat, 0) } else { (&moov, end) };
		let at = |it: u64| usize::try_from(it - base).unwrap();
		indexer.push(&data[at(range.start)..at(range.end)]).unwrap();
	}
	assert_eq!(
		indexer.finish().unwrap().tracks[0].samples[0].offset,
		end - u64::from(SIZE)
	);
}

#[test]
fn other_tracks_are_skipped() {
	let url = |flags| boxed(b"url ", &words(&[flags]));
	let alis = |flags| boxed(b"alis", &words(&[flags]));
	// Tables that would fail an audio or video track are not read.
	let broken = Track {
		stts: vec![],
		..Track::audio(1)
	};
	let huge = u64::MAX;
	let tracks = [
		(
			Track {
				handler: *b"text",
				..broken.clone()
			},
			Some(Skip::Handler),
		),
		(
			Track {
				timescale: 0,
				..broken.clone()
			},
			Some(Skip::Timescale),
		),
		(
			Track {
				entries: vec![opus(0), opus(0)],
				..broken.clone()
			},
			Some(Skip::Descriptions),
		),
		(
			Track {
				entries: vec![],
				..broken.clone()
			},
			Some(Skip::Descriptions),
		),
		(
			Track {
				dref: Some(url(0)),
				..broken.clone()
			},
			Some(Skip::ExternalData),
		),
		(
			Track {
				dref: Some(alis(0)),
				..broken.clone()
			},
			Some(Skip::ExternalData),
		),
		(broken.clone().edits(&[(huge, -1), (0, 0)]), Some(Skip::EditList)),
		(
			Track {
				dref: Some(url(1)),
				..Track::audio(1)
			},
			None,
		),
		(
			Track {
				dref: Some(alis(1)),
				..Track::audio(1)
			},
			None,
		),
		(
			Track {
				entries: vec![boxed(b"zzzz", &words(&[0, 1]))],
				..broken.clone()
			},
			Some(Skip::Codec),
		),
	];
	let traks: Vec<_> = tracks
		.iter()
		.zip(1..)
		.map(|((track, _), id)| Track { id, ..track.clone() })
		.collect();
	let index = Index::parse(&[mdat(1), moov(600, &traks, &[])].concat()).unwrap();
	let mut skipped = index.skipped.iter();
	let mut listed = index.tracks.iter();
	for ((_, reason), track) in tracks.iter().zip(&traks) {
		match reason {
			Some(reason) => {
				let it = skipped.next().unwrap();
				assert_eq!(
					(it.id, it.reason, it.handler.as_bytes()),
					(track.id, *reason, track.handler)
				);
				let first = track.entries.first().map(|entry| kind(entry[4..8].try_into().unwrap()));
				assert_eq!(it.kind, first);
			}
			None => {
				let it = listed.next().unwrap();
				assert_eq!((it.id, it.samples.len()), (track.id, 1));
				assert_eq!(it.entry().unwrap().kind.as_bytes(), track.entries[0][4..8]);
			}
		}
	}
	assert!(skipped.next().is_none() && listed.next().is_none());

	let twice = [mdat(1), moov(600, &[Track::audio(1), Track::audio(1)], &[])].concat();
	assert_eq!(Index::parse(&twice).unwrap_err(), Error::Invalid(kind(b"tkhd")));
}

/// Players accept repeated `udta` and `meta` boxes, which say nothing of the samples.
#[test]
fn repeated_metadata_is_ignored() {
	let extra = [boxed(b"udta", b"junk"), boxed(b"meta", &[])].concat().repeat(2);
	let trak = Track::audio(3).trak();
	let trak = boxed(b"trak", &[&trak[8..], &extra].concat());
	let movie = moov(1000, &[], &[]);
	let movie = boxed(b"moov", &[&movie[8..], &trak, &extra].concat());
	assert_eq!(
		Index::parse(&[mdat(3), movie].concat()).unwrap().tracks[0]
			.samples
			.len(),
		3
	);
}

/// A `tfhd` with these optional fields, an optional `tfdt`, and runs.
fn traf(id: u32, flags: u32, fields: &[u32], time: Option<u32>, runs: &[Vec<u32>]) -> Vec<u8> {
	let mut out = boxed(b"tfhd", &[words(&[flags, id]), words(fields)].concat());
	if let Some(time) = time {
		out.extend(boxed(b"tfdt", &words(&[0, time])));
	}
	for run in runs {
		out.extend(boxed(b"trun", &words(run)));
	}
	boxed(b"traf", &out)
}

fn moof(trafs: &[Vec<u8>]) -> Vec<u8> {
	boxed(b"moof", &[boxed(b"mfhd", &words(&[0, 1])), trafs.concat()].concat())
}

const MOOF_RELATIVE: u32 = 0x02_0000;

/// Append a fragment of `count` samples that takes all but its offset from the `trex`, with its
/// `mdat`, and return where its samples start.
fn append(file: &mut Vec<u8>, count: u32, time: Option<u32>) -> u64 {
	let make = |offset| moof(&[traf(1, MOOF_RELATIVE, &[], time, &[vec![1, count, offset]])]);
	let size = u32::try_from(make(0).len()).unwrap();
	let start = u64::try_from(file.len()).unwrap();
	file.extend(make(size + 8));
	file.extend(mdat(count));
	start + u64::from(size) + 8
}

const NOT_SYNC: u32 = 0x1_0000;

#[test]
fn fragments_continue_the_track() {
	let mut file = moov(1000, &[Track::audio(0)], &[[1, 1, 100, SIZE, NOT_SYNC]]);
	let mut starts = Vec::new();
	for (count, time) in [(3, Some(0)), (2, None), (1, Some(450)), (1, Some(900))] {
		let start = append(&mut file, count, time);
		starts.extend((0..count).map(|i| start + u64::from(i * SIZE)));
	}
	let samples = Index::parse(&file).unwrap().tracks.remove(0).samples;
	assert_eq!(pts(&samples), [0, 100, 200, 300, 400, 450, 900]);
	assert_eq!(offsets(&samples), starts);
	assert!(samples.iter().all(|sample| sample.keyframe && sample.duration == 100));
	// Without a keyframe, video never opens.
	let mut file = moov(1000, &[Track::video(0)], &[[1, 1, 100, SIZE, NOT_SYNC]]);
	append(&mut file, 3, Some(0));
	assert!(Index::parse(&file).unwrap().tracks[0].samples.is_empty());
}

#[test]
fn a_stale_fragment_time_is_refused() {
	for (times, previous) in [
		(&[Some(0), Some(0)][..], 100),
		(&[Some(0), None, Some(200)], 300),
		(&[Some(500), Some(300)], 600),
		(&[Some(0), Some(100)], 100),
	] {
		let mut file = moov(1000, &[Track::audio(0)], &[[1, 1, 100, SIZE, 0]]);
		for &time in times {
			append(&mut file, 2, time);
		}
		let decode_time = i64::from(times.last().unwrap().unwrap());
		assert_eq!(
			Index::parse(&file).unwrap_err(),
			Error::NonMonotonicDecodeTime {
				track: 1,
				decode_time,
				previous
			}
		);
	}
}

/// Rows override the `tfhd`, which overrides the `trex`. The first sample's flags override its row's.
#[test]
fn fragment_defaults() {
	let file = |trex: [u32; 5], flags: u32, fields: &[u32], runs: &[Vec<u32>]| {
		let init = moov(1000, &[Track::video(0)], &[trex]);
		let at = u32::try_from(init.len()).unwrap();
		// The base is the mdat's payload, ahead of the moov.
		let base = [&[0, 8][..], fields].concat();
		assert!(at < 1 << 20);
		let file = [mdat(20), init, moof(&[traf(1, 1 | flags, &base, Some(7), runs)])].concat();
		Index::parse(&file).map(|mut index| {
			let samples = index.tracks.remove(0).samples;
			samples
				.iter()
				.map(|s| (s.offset, s.size, s.dts, s.pts, s.duration, s.keyframe))
				.collect::<Vec<_>>()
		})
	};
	let trex = [1, 1, 100, 10, 0];
	assert_eq!(
		file(trex, 0, &[], &[vec![0, 2]]).unwrap(),
		[(8, 10, 7, 7, 100, true), (18, 10, 107, 107, 100, true)]
	);
	assert_eq!(
		file(trex, 0x38, &[50, 5, NOT_SYNC], &[vec![4, 2, 0]]).unwrap(),
		[(8, 5, 7, 7, 50, true), (13, 5, 57, 57, 50, false)]
	);
	// Duration, size, flags and a signed composition offset in each row, then a run that goes on.
	let rows = vec![
		1 << 24 | 0xf01,
		2,
		20,
		30,
		1,
		0,
		5,
		40,
		2,
		NOT_SYNC,
		(-2i32).cast_unsigned(),
	];
	assert_eq!(
		file(trex, 0x38, &[50, 5, NOT_SYNC], &[rows, vec![0, 1]]).unwrap(),
		[
			(28, 1, 7, 12, 30, true),
			(29, 2, 37, 35, 40, false),
			(31, 5, 77, 77, 50, false)
		]
	);
	// The fragment may name only the first description, and zero names none.
	for (movie, fragment, ok) in [
		(1, None, true),
		(0, None, true),
		(2, None, false),
		(1, Some(2), false),
		(2, Some(1), true),
		(1, Some(0), true),
		(2, Some(0), true),
	] {
		let trex = [1, movie, 100, 10, 0];
		let result = match fragment {
			Some(it) => file(trex, 2, &[it], &[vec![0, 1]]),
			None => file(trex, 0, &[], &[vec![0, 1]]),
		};
		assert_eq!(result.is_ok(), ok, "trex {movie}, tfhd {fragment:?}: {result:?}");
	}
	for run in [vec![0, u32::MAX], vec![0, 1 << 20]] {
		assert_eq!(
			file(trex, 0, &[], std::slice::from_ref(&run)),
			Err(Error::TooManyFileSamples(run[1].into()))
		);
	}
	assert_eq!(
		file(trex, 0, &[], &[vec![1, 1, 1 << 31]]),
		Err(Error::InvalidDataOffset)
	);
	assert!(matches!(
		file(trex, 0, &[], &[vec![0, 21]]),
		Err(Error::SampleOutsideMedia { .. })
	));
}

/// Without a base, a track fragment's data follows that of the one before, even of a track that is left
/// out. Its declared samples are counted and not walked, however many there are.
#[test]
fn a_skipped_fragment_moves_the_next_base() {
	let text = Track {
		id: 2,
		handler: *b"text",
		..Track::audio(0)
	};
	let init = moov(
		1000,
		&[Track::audio(0), text],
		&[[1, 1, 100, SIZE, 0], [2, 1, 100, 7, 0]],
	);
	let build = |offset, run: Vec<u32>| {
		moof(&[
			traf(2, 0, &[], None, &[vec![1, 2, offset], run]),
			traf(1, 0, &[], Some(0), &[vec![0, 3]]),
		])
	};
	for (run, size) in [(vec![0, 0], 0), (vec![0x200, 2, 3, 4], 7), (vec![0x100, 2, 3, 4], 14)] {
		let offset = u32::try_from(build(0, run.clone()).len()).unwrap() + 8;
		let media = boxed(b"mdat", &[0; 60]);
		let file = [init.clone(), build(offset, run), media].concat();
		let first = u64::try_from(init.len()).unwrap() + u64::from(offset) + 14 + size;
		let samples = Index::parse(&file).unwrap().tracks.remove(0).samples;
		assert_eq!(offsets(&samples), [first, first + 10, first + 20]);
	}
	// Runs that take no bytes are counted, not walked: these would take hours.
	let runs = vec![vec![0, u32::MAX]; 1000];
	let file = [init, moof(&[traf(2, 0, &[], None, &runs)])].concat();
	assert!(Index::parse(&file).unwrap().tracks[0].samples.is_empty());
}

/// What the file should list, by looking at all of its samples at once rather than one by one.
fn model(movie: u32, track: &Track, room: u32) -> Option<Vec<Sample2>> {
	let expand = |rows: &[[u32; 2]]| -> Vec<u32> {
		rows.iter()
			.flat_map(|&[count, value]| std::iter::repeat_n(value, usize::try_from(count).unwrap()))
			.collect()
	};
	let durations = expand(&track.stts);
	let compositions = track.ctts.as_ref().map(|(_, rows)| expand(rows));
	let mut all = Vec::new();
	let chunks = track.chunks.as_ref().unwrap();
	let mut dts = 0i128;
	for (chunk, &at) in chunks.iter().enumerate() {
		let number = u32::try_from(chunk + 1).unwrap();
		let each = track.stsc.iter().rev().find(|row| row[0] <= number).unwrap()[1];
		let mut offset = at;
		for _ in 0..each {
			let i = all.len();
			let size = track.sizes[i];
			if size > 0 && offset + u64::from(size) > u64::from(8 + room) {
				return None;
			}
			let shift = compositions.as_ref().map_or(0, |all| all[i].cast_signed());
			let number = u32::try_from(i + 1).unwrap();
			let is_key = track.handler == *b"soun" || track.stss.as_ref().is_none_or(|all| all.contains(&number));
			all.push((offset, size, dts, dts + i128::from(shift), durations[i], is_key));
			offset += u64::from(size);
			dts += i128::from(durations[i]);
		}
	}
	all.retain(|sample| sample.1 > 0);

	let (scale, movie) = (i128::from(track.timescale), i128::from(movie));
	let edits = track.edits.clone().unwrap_or_default();
	let empty: i128 = edits
		.iter()
		.take_while(|edit| edit.1 == -1)
		.map(|edit| i128::from(edit.0))
		.sum();
	let (mut start, mut delay, mut end) = (0, 0, i128::MAX);
	if let Some(at) = edits.iter().position(|edit| edit.1 != -1) {
		let (duration, time, rate) = edits[at];
		start = i128::from(time);
		if movie != 0 {
			delay = empty * scale / movie;
			if at + 1 == edits.len() && rate == 0x10000 && duration > 0 {
				end = start + (i128::from(duration) * scale + movie - 1) / movie;
			}
		}
		if track.handler == *b"soun" {
			let entry = &track.entries[0];
			let skip = i128::from(u16::from_be_bytes([entry[46], entry[47]])) * scale / 48_000;
			delay += (skip - start).max(0);
			start = (start - skip).max(0);
		}
	}

	// The first picture at or after the start that a decoder can get to.
	let mut first = None;
	for (i, sample) in all.iter().enumerate().filter(|(_, sample)| sample.3 >= start) {
		let from = all[..=i].iter().rposition(|it| it.5).filter(|&from| i - from <= 1024);
		if from.is_some_and(|from| from < i || sample.3 < end) {
			first = Some((from.unwrap(), i));
		}
		if from.is_some() || sample.3 >= end {
			break;
		}
	}
	let mut kept = Vec::new();
	if let Some((from, first)) = first {
		let opening = all[from].3;
		let rest = all[first..].iter().filter(|it| it.3 >= start.min(opening));
		kept = all[from..first].iter().chain(rest).copied().collect::<Vec<_>>();
		let lead = first - from;
		// Cut at the 17th picture in a row past the end.
		let is_past = |i: usize| kept[i].3 >= end;
		let cut = (lead..kept.len())
			.find(|&i| is_past(i) && i >= lead + 16 && (i - 16..i).all(is_past))
			.unwrap_or(kept.len());
		let last = (0..cut).rev().find(|&i| !is_past(i)).map_or(0, |i| i + 1);
		kept.truncate(last.max(lead));
	}
	let shown = kept.iter().map(|&(offset, size, dts, pts, duration, is_key)| {
		let pts = (pts - start).max(0) + delay;
		(
			offset,
			size,
			u64::try_from(pts).unwrap(),
			i64::try_from(dts - start + delay).unwrap(),
			duration,
			is_key,
		)
	});
	Some(shown.collect())
}

type Sample2 = (u64, u32, u64, i64, u32, bool);

#[test]
fn random_files_match_the_model() {
	let mut shown = 0;
	for seed in 1..=4_000 {
		let mut rng = Rng(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(seed));
		let (movie, tracks, file) = random_file(&mut rng);
		let room = u32::from_be_bytes(file[..4].try_into().unwrap()) - 8;
		let expected: Option<Vec<_>> = tracks.iter().map(|track| model(movie, track, room)).collect();
		let result = Index::parse(&file);
		match (&result, &expected) {
			(Ok(index), Some(expected)) => {
				assert_eq!(index.tracks.len(), tracks.len());
				for (track, expected) in index.tracks.iter().zip(expected) {
					let samples: Vec<Sample2> = track
						.samples
						.iter()
						.map(|s| (s.offset, s.size, s.pts, s.dts, s.duration, s.keyframe))
						.collect();
					shown += samples.len();
					assert_eq!(&samples, expected, "seed {seed}, movie {movie}, {:#?}", tracks);
				}
			}
			(Err(Error::SampleOutsideMedia { .. }), None) => {}
			_ => panic!("seed {seed}: {result:?}, {expected:?}, {tracks:#?}"),
		}
	}
	assert!(shown > 20_000, "{shown}");
}

// The previous Rust driver asked for all headers, then the movie, then each
// fragment in file order. Model those requests from the independent box builder.
#[test]
fn seek_order_and_inspection_match_the_file_layout() {
	for seed in 1..=128 {
		let mut rng = Rng(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(seed));
		let mut file = Vec::new();
		let mut headers = Vec::new();
		let mut fragments = Vec::new();
		let mut movie = 0..0;
		let mut samples = Vec::new();
		let count = rng.below(9);
		let position = rng.below(count + 1);
		let timescale = 1 + rng.below(90_000);
		for i in 0..=count {
			headers.push(file.len());
			if i == position {
				let start = file.len();
				file.extend(moov(timescale, &[Track::audio(0)], &[[1, 1, 100, SIZE, 0]]));
				movie = start..file.len();
				continue;
			}
			file.extend(boxed(b"free", &vec![0; rng.below(32) as usize]));
			let start = file.len();
			headers.push(start);
			let n = 1 + rng.below(8);
			let offset = append(&mut file, n, None);
			let end = offset as usize - 8;
			headers.push(end);
			fragments.push(start..end);
			samples.extend((0..n).map(|i| offset + u64::from(i * SIZE)));
			let fragment = kodecs_mp4::Fragment::parse(&file[start..end]).unwrap();
			let tracks = fragment.tracks().collect::<Result<Vec<_>>>().unwrap();
			assert_eq!(tracks.len(), 1);
			assert_eq!(tracks[0].sample_count, u64::from(n));
			assert_eq!(tracks[0].defaults.id, 1);
		}
		let init = kodecs_mp4::Init::parse(&file[movie.clone()]).unwrap();
		assert_eq!(init.timescale, timescale);
		let track = init.tracks().next().unwrap().unwrap();
		assert_eq!(track.encoded(), Track::audio(0).trak());
		let mut reader = Indexer::new(file.len() as u64);
		let ranges = headers
			.into_iter()
			.map(|at| at..(at + 16).min(file.len()))
			.chain([movie])
			.chain(fragments);
		for range in ranges {
			assert_eq!(
				reader.next_range(),
				Some(range.start as u64..range.end as u64),
				"seed {seed}"
			);
			reader.push(&file[range]).unwrap();
		}
		assert_eq!(reader.next_range(), None);
		let index = reader.finish().unwrap();
		assert_eq!(offsets(&index.tracks[0].samples), samples);
	}
}
