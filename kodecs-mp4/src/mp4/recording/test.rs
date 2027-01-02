use super::*;
use crate::{
	FourCC, Init,
	fmp4::{Brands, InitTrack, Input, Mux, Run, RunFlags, TrackKind},
	mp4::{Index, Indexer},
};
use std::num::NonZeroU32;

const LIMITS: Limits = Limits {
	metadata: 8192,
	samples: 4096,
	media: u64::MAX,
};

fn time(ticks: u64) -> Time {
	Time {
		ticks,
		scale: NonZeroU64::new(1_000).unwrap(),
	}
}

fn init(id: u32, audio: bool) -> Vec<u8> {
	init_with_extra(id, audio, &[])
}

fn init_with_extra(id: u32, audio: bool, extra: &[u8]) -> Vec<u8> {
	let mut entry = vec![0; if audio { 28 } else { 78 }];
	entry[7] = 1;
	entry.extend_from_slice(extra);
	let mut init = Vec::new();
	let track = InitTrack {
		id: NonZeroU32::new(id).unwrap(),
		timescale: NonZeroU32::new(1000).unwrap(),
		kind: if audio {
			TrackKind::Audio
		} else {
			TrackKind::Video {
				width: 320,
				height: 240,
			}
		},
		entry_kind: FourCC::new(if audio { *b"mp4a" } else { *b"avc1" }),
		entry_body: &entry,
		duration: 0,
		size: 0,
		flags: 0,
		media_start: None,
	};
	Mux::init(
		Brands {
			major: FourCC::new(*b"isom"),
			minor: 0,
			compatible: &[],
		},
		&[track],
		|b| init.extend(b),
	)
	.unwrap();
	init
}

fn fragment(id: u32, at: u64, samples: &[Input<'_>]) -> Vec<u8> {
	let mut data = Vec::new();
	Mux::new(LIMITS)
		.fragment(Run::new(id, 1, at, RunFlags::Inherited), samples, |b| data.extend(b))
		.unwrap();
	data
}

fn apply(file: &mut Vec<u8>, plan: &Finish) {
	for op in plan.operations() {
		match op {
			Operation::Truncate(at) => file.truncate(at as usize),
			Operation::Sync => {}
			Operation::Write(at, data) => {
				let start = at as usize;
				let end = start + data.len();
				file.resize(file.len().max(end), 0);
				file[start..end].copy_from_slice(data);
			}
		}
	}
}

fn repair(file: &[u8], chapters: &[Chapter<'_>]) -> Result<Option<Finish>> {
	let mut repair = Repair::new(file.len() as u64, LIMITS);
	while let Some(range) = repair.next_range() {
		repair.push(&file[range.start as usize..range.end as usize])?;
	}
	repair.finish(chapters)
}

fn field<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
	let start = bytes.windows(4).position(|k| k == kind).unwrap() - 4;
	api::next_box(&bytes[start..], None).unwrap().unwrap().body
}

#[test]
fn chapter_text_and_nero_survive_torn_headers_but_must_agree() {
	let init = init(2, true);
	assert_eq!(&field(&init, b"tkhd")[48..50], &[1, 0]);
	let (mut writer, mut file) = Writer::new(&init, LIMITS, Some(time(100)..time(950))).unwrap();
	let f = fragment(2, 50, &[Input::new(b"intro", 50, 0), Input::new(b"audio", 950, 0)]);
	assert!(writer.fragment(&f, &[]).unwrap().is_empty());
	file.extend(f);
	let chapters = [
		Chapter {
			time: time(700),
			title: "Fin",
		},
		Chapter {
			time: time(200),
			title: "replaced",
		},
		Chapter {
			time: time(99),
			title: &"X".repeat(256),
		},
		Chapter {
			time: time(200),
			title: "Café",
		},
		Chapter {
			time: time(950),
			title: "outside",
		},
	];
	let plan = writer.finish(&chapters).unwrap();
	assert_eq!(plan.0, repair(&file, &chapters).unwrap().unwrap().0);
	let growing = file.clone();
	apply(&mut file, &plan);
	let parsed = Init::parse(&file).unwrap();
	assert_eq!(parsed.duration, Some(850));
	let mut tracks = parsed.tracks().map(Result::unwrap);
	assert_eq!(tracks.next().unwrap().chapter_tracks.unwrap(), 3u32.to_be_bytes());
	let text = tracks.next().unwrap();
	drop(tracks);
	assert_eq!((text.id, text.handler.as_bytes()), (3, *b"text"));
	assert_eq!(text.entries().next().unwrap().unwrap().kind.as_bytes(), *b"tx3g");
	let nero = parsed.chapters.unwrap();
	assert_eq!(nero[8], 2);
	assert_eq!(&nero[9..17], &1_000_000u64.to_be_bytes());
	assert_eq!(&nero[17..23], b"\x05Caf\xc3\xa9");
	assert_eq!(&nero[23..31], &6_000_000u64.to_be_bytes());
	let body = field(&plan.0.tail, b"mdat");
	assert_eq!(&body[..7], b"\0\x05Caf\xc3\xa9");
	assert_eq!(&body[19..24], b"\0\x03Fin");
	let indexed = Index::parse(&file).unwrap();
	assert_eq!(indexed.skipped[0].id, 3);
	assert_eq!(indexed.tracks[0].samples[0].size, 5);
	assert!(repair(&file, &[]).unwrap().is_none());
	let at = plan.0.reserved as usize;
	for cut in 0..16 {
		let mut torn = file.clone();
		torn[at..at + cut].copy_from_slice(&growing[at..at + cut]);
		if let Some(p) = repair(&torn, &[]).unwrap() {
			assert!(p.0.kept);
			apply(&mut torn, &p);
		}
		assert_eq!(torn, file);
	}
	for marker in [b"Caf".as_slice(), b"chap", b"tx3g", b"co64"] {
		let mut changed = file.clone();
		let pos = plan.0.tail.windows(marker.len()).position(|b| b == marker).unwrap();
		changed[growing.len() + pos] ^= 1;
		let replacement = repair(&changed, &[]).unwrap().unwrap();
		assert!(replacement.0.reopen && !replacement.0.kept);
		apply(&mut changed, &replacement);
		assert!(Init::parse(&changed).unwrap().chapters.is_none());
	}
	let mut corrupt = file.clone();
	corrupt[at + 5] = b'x';
	assert!(repair(&corrupt, &[]).is_err());
	file.extend_from_slice(b"\0\0\0\x08moof");
	assert!(repair(&file, &[]).is_err());
}

#[test]
fn late_tracks_only_commit_with_a_complete_fragment() {
	let (mut writer, mut file) = Writer::new(&init(1, false), LIMITS, None).unwrap();
	let one = [Input::new(b"abc", 100, 0)];
	let video = fragment(1, 200, &one);
	assert!(writer.fragment(&video, &[]).unwrap().is_empty());
	file.extend(video);
	let initial = repair(&file, &[]).unwrap().unwrap();
	let audio = fragment(2, 0, &one);
	let description = init(2, true);
	let mut update = writer.fragment(&audio, &description[16..]).unwrap();
	update.extend(audio);
	for cut in 0..update.len() {
		let mut partial = file.clone();
		partial.extend_from_slice(&update[..cut]);
		assert_eq!(repair(&partial, &[]).unwrap().unwrap().0, initial.0);
	}
	file.extend(update);
	let plan = writer.finish(&[]).unwrap();
	assert_eq!(plan.0, repair(&file, &[]).unwrap().unwrap().0);
	apply(&mut file, &plan);
	let index = Index::parse(&file).unwrap();
	assert_eq!(index.tracks.len(), 2);
	assert_eq!(index.tracks[0].samples[0].pts, 200);
	assert_eq!(index.tracks[1].samples[0].pts, 0);
	assert_eq!(&field(&plan.0.tail, b"tkhd")[88..], &[1, 64, 0, 0, 0, 240, 0, 0]);
}

#[test]
fn sparse_media_crosses_the_short_header_boundary_without_allocating_it() {
	for n in [u32::MAX - 8, u32::MAX - 7, u32::MAX] {
		let (mut writer, mut head) = Writer::new(&init(1, false), LIMITS, None).unwrap();
		let mut f = fragment(1, 0, &[Input::new(b"z", 10, 0)]);
		f.truncate(f.len() - 9);
		let trun = f.windows(4).position(|w| w == b"trun").unwrap();
		let h = api::write_header(u32::from_be_bytes(*b"mdat"), n.into()).unwrap();
		assert_eq!(h.1, if n == u32::MAX - 8 { 8 } else { 16 });
		let offset = (f.len() + h.1) as u32;
		f[trun + 12..trun + 16].copy_from_slice(&offset.to_be_bytes());
		f[trun + 20..trun + 24].copy_from_slice(&n.to_be_bytes());
		f.extend_from_slice(&h.0[..h.1]);
		assert!(writer.fragment(&f, &[]).unwrap().is_empty());
		head.extend(f);
		let pos = head.len() as u64 + u64::from(n);
		let mut after = fragment(1, 10, &[Input::new(b"end", 10, 0)]);
		assert!(writer.fragment(&after, &[]).unwrap().is_empty());
		let plan = writer.finish(&[]).unwrap();
		let sparse = |r: Range<u64>, head: &[u8], after: &[u8]| -> Vec<u8> {
			assert!(r.end - r.start < 8192);
			r.map(|at| {
				if at >= pos {
					after[(at - pos) as usize]
				} else {
					head.get(at as usize).copied().unwrap_or(0)
				}
			})
			.collect()
		};
		let mut repair = Repair::new(pos + after.len() as u64, LIMITS);
		while let Some(range) = repair.next_range() {
			repair.push(&sparse(range, &head, &after)).unwrap();
		}
		assert_eq!(repair.finish(&[]).unwrap().unwrap().0, plan.0);
		let at = plan.0.reserved as usize;
		head[at..at + 16].copy_from_slice(&plan.0.mdat);
		let last = pos + after.len() as u64 - 3;
		after.extend(plan.0.tail);
		let mut index = Indexer::new(pos + after.len() as u64);
		while let Some(range) = index.next_range() {
			index.push(&sparse(range, &head, &after)).unwrap();
		}
		let index = index.finish().unwrap();
		assert_eq!(index.tracks[0].samples[0].size, n);
		assert_eq!(index.tracks[0].samples[1].offset, last);
		assert!(last > u64::from(u32::MAX));
	}
}

#[test]
fn varied_runs_round_trip_against_a_flat_sample_log() {
	let mut seed = 17u32;
	let mut draw = || {
		seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
		seed
	};
	for _ in 0..32 {
		let (mut writer, mut file) = Writer::new(&init(1, false), LIMITS, None).unwrap();
		let mut expected = Vec::new();
		let mut at = 0;
		for _ in 0..1 + draw() % 10 {
			let start = at;
			let mut rows = Vec::new();
			let mut flags = Vec::new();
			for i in 0..1 + draw() % 10 {
				let n = 1 + draw() % 7;
				let delta = 1 + draw() % 100;
				rows.push(Input::new(&b"payload"[..n as usize], delta, 0));
				flags.push(if i == 0 { 0 } else { 1 << 16 });
				expected.push((at, delta, n, i == 0));
				at += u64::from(delta);
			}
			let run = Run::new(1, 1, start, RunFlags::PerSample(&flags));
			let mut f = Vec::new();
			Mux::new(LIMITS).fragment(run, &rows, |b| f.extend(b)).unwrap();
			assert!(writer.fragment(&f, &[]).unwrap().is_empty());
			file.extend(f);
		}
		let plan = writer.finish(&[]).unwrap();
		assert_eq!(repair(&file, &[]).unwrap().unwrap().0, plan.0);
		apply(&mut file, &plan);
		let index = Index::parse(&file).unwrap();
		let actual: Vec<_> = index.tracks[0]
			.samples
			.iter()
			.map(|s| {
				let start = s.offset as usize;
				assert_eq!(&file[start..start + s.size as usize], &b"payload"[..s.size as usize]);
				(s.pts, s.duration, s.size, s.keyframe)
			})
			.collect();
		assert_eq!(actual, expected);
	}
}

#[test]
fn legacy_signed_ctts_and_chapters_require_the_exact_old_index() {
	let file = include_bytes!("../../../tests/data/legacy-chapters.mp4");
	assert!(repair(file, &[]).unwrap().is_none());
	let mut damaged = file.to_vec();
	let last = damaged.windows(4).rposition(|w| w == b"co64").unwrap();
	damaged[last + 19] ^= 1;
	assert!(repair(&damaged, &[]).unwrap().is_some());
}

#[test]
fn invalid_inputs_are_terminal_and_empty_files_request_no_bytes() {
	assert_eq!(FourCC::new(*b"raw ").to_string(), "raw ");
	let empty = Repair::new(0, LIMITS);
	assert!(empty.next_range().is_none());
	assert!(empty.finish(&[]).is_err());

	let mut damaged = Repair::new(100, LIMITS);
	assert!(damaged.push(b"short").is_err());
	assert!(damaged.next_range().is_none());
	assert_eq!(damaged.push(b"more"), Err(Error::State));
	assert_eq!(damaged.finish(&[]).unwrap_err(), Error::State);

	let (mut writer, mut file) = Writer::new(&init(1, true), LIMITS, None).unwrap();
	let f = fragment(1, 0, &[Input::new(b"x", 300, 0)]);
	assert!(writer.fragment(&f, &[]).unwrap().is_empty());
	file.extend(f.clone());
	let mut marks = (0..256)
		.map(|i| Chapter {
			time: time(i),
			title: "x",
		})
		.collect::<Vec<_>>();
	let mut recovery = Repair::new(file.len() as u64, LIMITS);
	while let Some(range) = recovery.next_range() {
		recovery.push(&file[range.start as usize..range.end as usize]).unwrap();
	}
	assert!(recovery.finish(&marks).is_err());
	assert!(writer.finish(&marks).is_err());
	marks.pop();
	let longest = "x".repeat(255);
	for mark in &mut marks {
		mark.title = &longest;
	}
	let plan = writer.finish(&marks).unwrap();
	assert_eq!(recovery.finish(&marks).unwrap().unwrap().0, plan.0);
	apply(&mut file, &plan);
	assert!(repair(&file, &[]).unwrap().is_none());
	let long = "é".repeat(128);
	marks[0].title = &long;
	assert!(writer.finish(&marks).is_err());

	assert!(writer.fragment(b"short", &[]).is_err());
	assert_eq!(writer.fragment(&f, &[]), Err(Error::State));
	assert_eq!(writer.finish(&[]).unwrap_err(), Error::State);
}

#[test]
fn repair_refuses_broken_descriptor_framing_before_copying_the_entry() {
	// A mutation of an ES descriptor tag from the downstream repair fuzzer.
	let mut file = init_with_extra(1, true, b"\0\0\0\x0eesds\0\0\0\0A\0");
	assert!(Writer::new(&file, LIMITS, None).is_err());
	file.splice(16..16, *b"\0\0\0\x10free\0\0\0\0\0\0\0\0");
	assert!(matches!(repair(&file, &[]), Err(Error::Invalid(kind)) if kind.as_bytes() == *b"esds"));
}

#[test]
fn recording_and_repair_refuse_encryption_and_auxiliary_data() {
	for (audio, clear, encrypted) in [(true, b"mp4a", b"enca"), (false, b"avc1", b"encv")] {
		let mut file = init(1, audio);
		let at = file.windows(4).position(|b| b == clear).unwrap();
		file[at..at + 4].copy_from_slice(encrypted);
		assert!(matches!(Writer::new(&file, LIMITS, None), Err(Error::Unsupported(k)) if k.as_bytes() == *encrypted));
		file.splice(16..16, *b"\0\0\0\x10free\0\0\0\0\0\0\0\0");
		assert!(matches!(repair(&file, &[]), Err(Error::Unsupported(k)) if k.as_bytes() == *encrypted));
	}
	for kind in [b"senc", b"saiz", b"saio", b"pssh"] {
		let (mut writer, mut file) = Writer::new(&init(1, false), LIMITS, None).unwrap();
		let mut f = fragment(1, 0, &[Input::new(b"frame", 10, 0)]);
		let at = f.windows(4).position(|b| b == b"mdat").unwrap() - 4;
		let traf = f.windows(4).position(|b| b == b"traf").unwrap() - 4;
		let offset = f.windows(4).position(|b| b == b"trun").unwrap() + 12;
		let mut fields = vec![0, offset];
		if kind != b"pssh" {
			fields.push(traf);
		}
		for start in fields {
			let word = &mut f[start..start + 4];
			let size = u32::from_be_bytes(word.as_ref().try_into().unwrap());
			word.copy_from_slice(&(size + 16).to_be_bytes());
		}
		let mut extra = [0; 16];
		extra[3] = 16;
		extra[4..8].copy_from_slice(kind);
		f.splice(at..at, extra);
		assert!(matches!(writer.fragment(&f, &[]), Err(Error::Unsupported(k)) if k.as_bytes() == *kind));
		file.extend(f);
		assert!(matches!(repair(&file, &[]), Err(Error::Unsupported(k)) if k.as_bytes() == *kind));
	}
}

// Compare the native command array to the previous Rust operation sequence,
// including every durability barrier (contents alone cannot detect a lost sync).
#[test]
fn recording_operations_match_the_durable_write_order() {
	use Operation::{Sync, Truncate, Write};
	for reopen in [false, true] {
		for kept in [false, true] {
			let plan = Finish(api::Finish {
				offset: 123,
				tail: b"trailer".to_vec(),
				reserved: 16,
				mdat: b"\0\0\0\x01mdat\0\0\0\0\0\0\0k".to_vec(),
				reopen,
				kept,
			});
			let mut expected = Vec::new();
			if reopen {
				expected.extend([Write(16, b"\0\0\0\x10free"), Sync]);
			}
			if !kept {
				expected.extend([Truncate(123), Sync, Write(123, b"trailer")]);
			}
			expected.extend([Write(24, b"\0\0\0\0\0\0\0k"), Sync, Write(16, b"\0\0\0\x01mdat"), Sync]);
			assert_eq!(plan.operations().collect::<Vec<_>>(), expected);
		}
	}
}
