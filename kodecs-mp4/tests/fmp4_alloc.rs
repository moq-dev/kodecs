//! Allocation ceilings for the amplification cases from moq-mux's fmp4/metadata.rs.
//! The same allocator fails each allocation in turn during indexing and repair.
#[expect(dead_code, reason = "shared builders also serve the index tests")]
mod common;
use common::{Track, boxed, mdat, moov, words};
use kodecs_mp4::{
	Error, FourCC, Result,
	fmp4::{Demux, Event, Input, Limits, Mux, Run, RunFlags},
	mp4::{self, Indexer, Repair, Writer},
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
	/// Successful allocations left before failing one request on this thread.
	static LEFT: Cell<Option<usize>> = const { Cell::new(None) };
	static BYTES: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: Return null or forward unchanged. The const TLS cells do not allocate.
// The default realloc goes through alloc and preserves the old block on failure.
// Counting cumulative requests also bounds the peak, including Vec growth.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		let fail = LEFT.try_with(|left| match left.get() {
			Some(n) => {
				left.set(n.checked_sub(1));
				n == 0
			}
			None => false,
		});
		if matches!(fail, Ok(true)) {
			return std::ptr::null_mut();
		}
		let _ = BYTES.try_with(|b| b.set(b.get().saturating_add(layout.size())));
		// SAFETY: the caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}
	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: this is the pointer and layout allocated through System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn measured(reader: &mut Demux, data: &[u8]) -> (Result<usize>, usize) {
	let mut emitted = 0;
	BYTES.set(0);
	let result = reader.push(data, |event| {
		if let Event::Data(chunk) = event {
			emitted += chunk.len()
		}
	});
	(result.map(|()| emitted), BYTES.get())
}

fn header_only(data: &[u8], kind: &[u8; 4]) {
	// A refused box must cost at most as much as its header, regardless of body.
	let mut reader = Demux::new();
	let (_, header) = measured(&mut reader, b"\0\0\0\x08free");
	let (result, used) = measured(&mut reader, data);
	assert_eq!(
		result,
		Err(Error::MetadataTooLarge {
			kind: FourCC::new(*kind),
			size: (data.len() - 8) as u64
		})
	);
	assert!(used <= header, "{used} vs {header}");
}

#[test]
fn oversized_metadata_and_skipped_payloads() {
	let count = 1 << 20;
	let mut run = words(&[0x200, count]);
	run.resize(8 + count as usize * 4, 0);
	for kind in [b"moov", b"moof"] {
		header_only(&boxed(kind, &boxed(b"trun", &run)), kind);
	}
	for kind in [b"free", b"uuid", b"emsg", b"mfra"] {
		let mut reader = Demux::new();
		let header = [&words(&[1])[..], kind, &(1u64 << 62).to_be_bytes()].concat();
		reader.push(&header, |_| {}).unwrap();
		assert_eq!(measured(&mut reader, &run), (Ok(0), 0));
		assert!(reader.finish().is_err());
	}
}

fn fields(id: u32, runs: &[u8]) -> Vec<u8> {
	let mut body = boxed(b"tfhd", &words(&[0x20018, id, 1, 1]));
	body.extend(boxed(b"tfdt", &words(&[0, 0])));
	body.extend(runs);
	boxed(b"traf", &body)
}

fn fragment(trafs: &[u8], media: u32) -> Vec<u8> {
	let mut body = boxed(b"mfhd", &words(&[0, 1]));
	body.extend(trafs);
	let mut out = boxed(b"moof", &body);
	out.extend(words(&[media + 8]));
	out.extend(b"mdat");
	out
}

#[test]
fn fieldless_counts_cost_one_cursor_per_run_and_no_media_allocations() {
	let run = |n| boxed(b"trun", &words(&[0, n]));
	let mut one = Demux::new();
	let (result, one_cursor) = measured(&mut one, &fragment(&fields(1, &run(1)), 1));
	assert_eq!(result, Ok(0));
	let count = 131_072;
	let mut reader = Demux::new();
	let (result, used) = measured(&mut reader, &fragment(&fields(1, &run(count)), count));
	assert_eq!(result, Ok(0));
	assert!(used <= one_cursor, "{used} vs {one_cursor}");
	let data = vec![0; count as usize];
	assert_eq!(measured(&mut reader, &data), (Ok(data.len()), 0));
	reader.finish().unwrap();

	// Same number of runs, wildly different counts. All limits apply before data.
	let repeated = |n| fragment(&fields(1, &run(n).repeat(1000)), 1);
	let mut reader = Demux::new();
	let (result, small) = measured(&mut reader, &repeated(1));
	assert_eq!(
		result,
		Err(Error::SampleRangeOutOfBounds {
			start: 1,
			size: 1,
			len: 1
		})
	);
	let mut reader = Demux::new();
	let (result, huge) = measured(&mut reader, &repeated(u32::MAX));
	assert_eq!(result, Err(Error::TooManyFragmentSamples(u64::from(u32::MAX) * 1000)));
	assert!(huge <= small);
	let mut reader = Demux::with_limits(Limits {
		metadata: 1024,
		samples: u64::MAX,
		media: u64::MAX,
	});
	let (result, used) = measured(&mut reader, &fragment(&fields(1, &run(u32::MAX)), 1));
	assert_eq!(
		result,
		Err(Error::SampleRangeOutOfBounds {
			start: 1,
			size: 1,
			len: 1
		})
	);
	assert!(used <= one_cursor);
	let half = run(count / 2);
	let tracks = [fields(1, &half), fields(2, &[half, run(1)].concat())].concat();
	let (result, used) = measured(&mut Demux::new(), &fragment(&tracks, count + 1));
	assert_eq!(result, Err(Error::TooManyFragmentSamples(u64::from(count) + 1)));
	assert!(used <= one_cursor + tracks.len());
}

// For a single push, no nested count, list or string should allocate more
// than the same wire bytes in an opaque box plus the same track metadata.
fn compare(name: &str, track: Track, valid: bool) {
	let data = moov(1000, &[track], &[]);
	let mut baseline = Track::video(0);
	let base = moov(1000, &[baseline.clone()], &[]).len();
	baseline.extra = boxed(b"free", &vec![0; data.len().saturating_sub(base + 8)]);
	let control = moov(1000, &[baseline], &[]);
	let (result, ceiling) = measured(&mut Demux::new(), &control);
	assert_eq!(result, Ok(0));
	let (result, used) = measured(&mut Demux::new(), &data);
	assert_eq!(result.is_ok(), valid, "{name}: {result:?}");
	assert!(used <= ceiling, "{name}: {used} > {ceiling}");
}

#[test]
fn counts_lists_namespaces_and_recursive_boxes_stay_opaque() {
	let tiny = boxed(b"free", &[]).repeat(65_536);
	let count = boxed(b"trun", &words(&[0, u32::MAX]));
	let mut deep = Vec::new();
	for i in (1u32..=4096).rev() {
		deep.extend(words(&[i * 8]));
		deep.extend(b"eyes");
	}
	let mut extras = vec![
		boxed(b"meta", &[words(&[0]), tiny.clone()].concat()),
		boxed(b"meta", &boxed(b"moov", &boxed(b"meta", &count))),
		boxed(
			b"iinf",
			&[
				words(&[1 << 24, 65536]),
				boxed(b"infe", b"\x02\0\0\0\0\x01\0\0zzzz\0").repeat(65_536),
			]
			.concat(),
		),
		boxed(b"mett", b"\0\0\0\0\0\0\0\x01text/plain"),
		boxed(b"metx", b"\0\0\0\0\0\0\0\x01\0text/plain\0"),
	];
	for v in 0u32..=3 {
		let mut group = words(&[v << 24, u32::from_be_bytes(*b"roll")]);
		group.extend(words(&vec![0; v.min(2) as usize]));
		group.extend(u32::MAX.to_be_bytes());
		extras.push(boxed(b"sgpd", &group));
		if v <= 2 {
			let mut loc = words(&[v << 24, 1]);
			loc.extend(vec![0; 4 + 2 * v as usize]);
			loc.extend(u16::MAX.to_be_bytes());
			extras.push(boxed(b"iloc", &loc));
		}
	}
	for name in [b"wave", b"ilst", b"zzzz", b"udta", b"mdat"] {
		extras.push(boxed(name, &count));
	}
	for extra in extras {
		compare(
			"stbl child",
			Track {
				extra,
				..Track::video(0)
			},
			true,
		);
	}
	let mut prefix = vec![0; 78];
	prefix[7] = 1;
	for spatial in [
		boxed(b"sv3d", &boxed(b"proj", &tiny)),
		boxed(b"vexu", &boxed(b"pack", &tiny)),
		boxed(b"vexu", &boxed(b"eyes", &boxed(b"cams", &tiny))),
		boxed(b"vexu", &boxed(b"eyes", &boxed(b"cmfy", &tiny))),
		boxed(b"vexu", &deep),
		count,
		boxed(b"st3d", &[]).repeat(65_536),
	] {
		let duplicate = &spatial[4..8] == b"st3d";
		let entry = boxed(b"avc1", &[prefix.clone(), spatial].concat());
		compare(
			"visual child",
			Track {
				entries: vec![entry],
				..Track::video(0)
			},
			!duplicate,
		);
	}
	compare(
		"tiny stsd entries",
		Track {
			entries: vec![boxed(b"free", &[]); 65_536],
			..Track::video(0)
		},
		false,
	);
	let mut hvcc = vec![1];
	hvcc.resize(22, 0);
	hvcc.extend([1, 32, 255, 255]);
	hvcc.resize(26 + 2 * 65535, 0);
	let hevc = boxed(b"hvc1", &[prefix, boxed(b"hvcC", &hvcc)].concat());
	compare(
		"empty parameter sets",
		Track {
			entries: vec![hevc],
			..Track::video(0)
		},
		true,
	);
	let mut comments = words(&[0]);
	comments.extend(65536u32.to_le_bytes());
	comments.resize(8 + 4 * 65536, 0);
	let dfla = [words(&[0, 0x84000000 | comments.len() as u32]), comments].concat();
	let flac = boxed(
		b"fLaC",
		&[
			words(&[0, 1, 0, 0, 2 << 16 | 16, 0, 48000 << 16]),
			boxed(b"dfLa", &dfla),
		]
		.concat(),
	);
	compare(
		"empty Vorbis comments",
		Track {
			entries: vec![flac],
			..Track::audio(0)
		},
		true,
	);
}

fn failing<T>(skip: usize, call: impl FnOnce() -> T) -> (T, bool) {
	LEFT.set(Some(skip));
	let result = call();
	(result, LEFT.take().is_none())
}

const LIMITS: Limits = Limits {
	metadata: usize::MAX,
	samples: u64::MAX,
	media: u64::MAX,
};

/// Feed the top-level headers, leaving the whole movie for one push.
fn headers(media: &[u8], movie: &[u8], limits: Limits) -> Indexer {
	let file = [media, movie].concat();
	let mut indexer = Indexer::with_limits(file.len() as u64, limits);
	let body = media.len() as u64..file.len() as u64;
	loop {
		let range = indexer.next_range().unwrap();
		if range == body {
			return indexer;
		}
		indexer.push(&file[range.start as usize..range.end as usize]).unwrap();
	}
}

#[test]
fn track_allocations_fail_closed() {
	let media = mdat(16);
	let movie = moov(1000, &[Track::audio(16)], &[]);
	for skip in 0.. {
		let mut indexer = headers(&media, &movie, LIMITS);
		let (result, failed) = failing(skip, || indexer.push(&movie));
		if !failed {
			assert!(skip > 0);
			result.unwrap();
			assert_eq!(indexer.finish().unwrap().tracks[0].samples.len(), 16);
			break;
		}
		assert_eq!(result, Err(Error::OutOfMemory), "allocation {skip}");
		assert_eq!(indexer.next_range(), None);
		assert_eq!(indexer.push(&movie), Err(Error::State));
		assert_eq!(indexer.finish().unwrap_err(), Error::State);
	}
}

#[test]
fn track_budget_precedes_sample_and_entry_allocations() {
	let track = Track::audio(1);
	let room = size_of::<mp4::Track>() + track.entries[0].len();
	let movie = moov(1000, &[track], &[]);
	// Each mdat costs two offsets. Leave room for the ID map but not the whole track.
	let metadata = movie.len();
	let media = mdat(1).repeat((metadata - room) / size_of::<[u64; 2]>());
	let mut indexer = headers(&media, &movie, Limits { metadata, ..LIMITS });
	let (result, failed) = failing(1, || indexer.push(&movie));
	assert!(!failed, "allocated past the ID map");
	assert!(matches!(result, Err(Error::MetadataTooLarge { kind, .. }) if kind == FourCC::new(*b"trak")));
}

#[test]
fn finish_only_allocates_the_track_list() {
	let media = mdat(256);
	let movie = moov(1000, &[Track::audio(256)], &[]);
	let ready = || {
		let mut indexer = headers(&media, &movie, LIMITS);
		indexer.push(&movie).unwrap();
		indexer
	};
	let indexer = ready();
	let (result, failed) = failing(0, || indexer.finish());
	assert!(failed);
	assert_eq!(result.unwrap_err(), Error::OutOfMemory);
	let indexer = ready();
	let (result, failed) = failing(1, || indexer.finish());
	assert!(!failed, "allocated a second sample list");
	let index = result.unwrap();
	let samples = &index.tracks[0].samples;
	assert_eq!(samples.len(), 256);
	assert_eq!(samples[255].pts, 255 * 100);
}

#[test]
fn pending_update_failure_ends_repair_and_a_fresh_pass_recovers() {
	let movie = moov(1000, &[Track::audio(1)], &[[1, 1, 0, 0, 0]]);
	let init = [boxed(b"ftyp", b"isom\0\0\0\0"), movie.clone()].concat();
	let (mut writer, mut file) = Writer::new(&init, LIMITS, None).unwrap();
	let mut fragment = Vec::new();
	Mux::new(LIMITS)
		.fragment(
			Run::new(1, 1, 0, RunFlags::Inherited),
			&[Input::new(b"audio", 100, 0)],
			|b| fragment.extend(b),
		)
		.unwrap();
	file.extend(writer.fragment(&fragment, &movie).unwrap());
	// The pending description is the body of the moov at the end of the prefix.
	let update = file.len() - movie.len() + 8..file.len();
	file.extend(fragment);
	let expected = writer.finish(&[]).unwrap();
	for skip in 0.. {
		let mut repair = Repair::new(file.len() as u64, LIMITS);
		loop {
			let range = repair.next_range().unwrap();
			let range = range.start as usize..range.end as usize;
			if range == update {
				break;
			}
			repair.push(&file[range]).unwrap();
		}
		let (result, failed) = failing(skip, || repair.push(&file[update.clone()]));
		if !failed {
			// At least the body copy and the pending list itself.
			assert!(skip >= 2);
			result.unwrap();
			while let Some(range) = repair.next_range() {
				repair.push(&file[range.start as usize..range.end as usize]).unwrap();
			}
			let recovered = repair.finish(&[]).unwrap().unwrap();
			assert!(recovered.operations().eq(expected.operations()));
			break;
		}
		assert_eq!(result, Err(Error::OutOfMemory), "allocation {skip}");
		assert_eq!(repair.next_range(), None);
		assert_eq!(repair.push(&[]), Err(Error::State));
		assert_eq!(repair.finish(&[]).unwrap_err(), Error::State);
	}
}

#[test]
fn fragment_reserves_one_header_and_only_needs_heap_rows_for_multiple_samples() {
	let samples = [Input::new(b"x", 1024, 0); 64];
	for count in [0, 1, samples.len()] {
		let mux = Mux::new(LIMITS);
		let run = Run::new(1, 1, 0, RunFlags::Inherited);
		let allocations = 1 + usize::from(count > 1);
		for skip in 0..=allocations {
			let mut calls = 0;
			let (result, refused) = failing(skip, || mux.fragment(run, &samples[..count], |_| calls += 1));
			if skip < allocations {
				assert!(refused);
				assert_eq!(result, Err(Error::OutOfMemory));
				assert_eq!(calls, 0);
			} else {
				assert!(!refused);
				assert_eq!(result, Ok(count as u64 * 1024));
				assert_eq!(calls, count + 1);
			}
		}
	}
}
