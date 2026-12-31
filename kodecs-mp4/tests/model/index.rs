//! Every bounded order of a file's boxes through an [`Indexer`], refused at each of its ranges too.

use super::*;
use klaw::{Disabled, History, ReplayCx};
use kodecs_mp4::mp4::{Index, Indexer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The `moov`, which lists no samples itself.
	Movie,
	/// A `moof` and its `mdat`.
	Fragment,
	Free,
	/// The file ends inside a box header.
	Cut,
	/// The file ends inside a box that no sample needs.
	CutFree,
	/// The file ends inside a `moof`.
	CutMoof,
}

#[derive(Default)]
struct Reference {
	movies: usize,
	fragments: usize,
	/// Whether the last box is not whole.
	ends: Option<Event>,
	ranges: usize,
}

struct Model;

fn slice(file: &[u8], indexer: &Indexer) -> Option<Vec<u8>> {
	let range = indexer.next_range()?;
	assert!(range.start < range.end, "an empty range");
	Some(file[range.start as usize..range.end as usize].to_vec())
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		if it.ends.is_none() {
			out.extend([
				Event::Movie,
				Event::Fragment,
				Event::Free,
				Event::Cut,
				Event::CutFree,
				Event::CutMoof,
			]);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let mut file = Vec::new();
		let mut it = Reference::default();
		for &event in history {
			if it.ends.is_some() {
				return Err(Disabled);
			}
			match event {
				Event::Movie => {
					file.extend(&init(1)[16..]);
					it.movies += 1;
				}
				Event::Fragment => {
					let at = it.fragments as u64 * 20;
					file.extend(fragment(1, at, &[b"ab", b"cde"], Some(TICKS)).0);
					it.fragments += 1;
				}
				Event::Free => file.extend(boxed(b"free", b"xyz")),
				Event::Cut => file.extend(b"\0\0\0"),
				Event::CutFree => file.extend(b"\0\0\0\x20free"),
				Event::CutMoof => file.extend(b"\0\0\0\x20moof"),
			}
			if matches!(event, Event::Cut | Event::CutFree | Event::CutMoof) {
				it.ends = Some(event);
			}
		}

		// The boxes are read in order, and only then is a missing one missed.
		let expected = match (it.movies, it.ends) {
			(2.., _) => Err(Error::Duplicate(FourCC::new(*b"moov"))),
			(_, Some(Event::CutMoof)) => Err(Error::Truncated(FourCC::new(*b"moof"))),
			(0, _) => Err(Error::Missing(FourCC::new(*b"moov"))),
			_ => Ok(()),
		};
		let index = Index::parse(&file);
		cx.require(
			index.as_ref().map(|_| ()) == expected.as_ref().copied(),
			"the result matches the reference",
		);
		if let Ok(index) = &index {
			let samples = &index.tracks[0].samples;
			cx.require(samples.len() == it.fragments * 2, "every fragment is indexed");
			for (number, sample) in samples.iter().enumerate() {
				let start = sample.offset as usize;
				let data = &file[start..start + sample.size as usize];
				cx.require(data == [&b"ab"[..], b"cde"][number % 2], "samples lie where they are");
				cx.require(
					sample.pts == number as u64 * u64::from(TICKS),
					"samples keep their times",
				);
			}
		}

		// Any range may be refused, and one that is ends the index.
		for failing in 0.. {
			let mut indexer = Indexer::new(file.len() as u64);
			let mut error = None;
			for _ in 0..failing {
				let Some(data) = slice(&file, &indexer) else { break };
				if let Err(refused) = indexer.push(&data) {
					error = Some(refused);
					break;
				}
			}
			if error.is_none() {
				let Some(data) = slice(&file, &indexer) else {
					it.ranges = failing;
					cx.require(indexer.push(b"x") == Err(Error::Eof), "nothing is left to push");
					cx.require(indexer.push(b"") == Err(POISONED), "poisoned by a push past the end");
					break;
				};
				cx.require(indexer.push(&data[1..]).is_err(), "an index takes whole ranges");
			} else {
				cx.require(error.as_ref() == index.as_ref().err(), "parse reports the same error");
			}
			cx.require(indexer.next_range().is_none(), "poisoned next_range");
			cx.require(indexer.push(b"") == Err(POISONED), "poisoned empty push");
			cx.require(indexer.push(b"x") == Err(POISONED), "poisoned push");
			cx.require(indexer.finish().err() == Some(POISONED), "poisoned finish");
			if error.is_some() {
				break;
			}
		}
		Ok(it)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		it.ends.is_some().then_some(()).ok_or("Stuck")
	}
}

#[test]
fn boxes_in_any_order() {
	let started = std::time::Instant::now();
	let stats = klaw::history(Model)
		.up_to(6)
		.cover("two fragments", |_, it| {
			it.movies == 1 && it.fragments == 2 && it.ranges > 6
		})
		.check()
		.unwrap()
		.stats;
	println!("index: {stats:?} in {:?}", started.elapsed());
}

/// Read a sparse file that repeats these bytes, returning
/// how many boxes are taken before the error that ends the index.
fn flood(mut indexer: Indexer, header: &[u8]) -> (usize, Error) {
	for count in 0.. {
		let range = indexer.next_range().unwrap();
		let data: Vec<_> = header
			.iter()
			.copied()
			.cycle()
			.take((range.end - range.start) as usize)
			.collect();
		if let Err(error) = indexer.push(&data) {
			assert!(indexer.next_range().is_none());
			return (count, error);
		}
	}
	unreachable!()
}

#[test]
fn a_flood_of_boxes_is_refused() {
	let limits = Limits {
		metadata: 4096,
		samples: u64::MAX,
		media: u64::MAX,
	};
	// Each place takes 16 bytes, so there is room for 256.
	for (kind, header) in [(b"moof", &b"\0\0\0\x08moof"[..]), (b"mdat", b"\0\0\0\x09mdat\0")] {
		let (count, error) = flood(Indexer::with_limits(1 << 40, limits), header);
		assert_eq!(count, 256);
		assert_eq!(
			error,
			Error::MetadataTooLarge {
				kind: FourCC::new(*kind),
				size: 4096 + 16,
			}
		);
	}
}

/// The default limits end one too, at 128 MiB.
#[test]
#[cfg_attr(miri, ignore = "millions of boxes")]
fn a_flood_of_boxes_is_refused_by_default() {
	let (count, error) = flood(Indexer::new(1 << 40), b"\0\0\0\x08moof");
	assert_eq!(count, 8 << 20);
	assert!(matches!(error, Error::MetadataTooLarge { .. }));
}

fn index_with(file: &[u8], limits: Limits) -> Result<Index, Error> {
	let mut indexer = Indexer::with_limits(file.len() as u64, limits);
	while let Some(data) = slice(file, &indexer) {
		indexer.push(&data)?;
	}
	indexer.finish()
}

#[test]
fn tracks_and_bodies_count_towards_the_limits() {
	let whole = init(1);
	let moov = &whole[16..];
	let body = moov.len() - 8;
	let trak_at = moov.windows(4).position(|it| it == b"trak").unwrap() - 4;
	let trak_len = u32::from_be_bytes(moov[trak_at..trak_at + 4].try_into().unwrap()) as usize;
	let trak = &moov[trak_at..trak_at + trak_len];
	let limits = Limits {
		metadata: body,
		samples: u64::MAX,
		media: u64::MAX,
	};
	let too_large = |kind: &[u8; 4], size: usize| Error::MetadataTooLarge {
		kind: FourCC::new(*kind),
		size: size as u64,
	};

	// A body over the limit is refused by its header.
	let smaller = Limits {
		metadata: body - 1,
		..limits
	};
	assert_eq!(index_with(moov, smaller).unwrap_err(), too_large(b"moov", body));

	// Tracks with distinct IDs, of which each is kept, against a limit that the moov alone meets.
	let mut tracks = moov[8..].to_vec();
	let tkhd = trak.windows(4).position(|it| it == b"tkhd").unwrap();
	// The ID follows the version, flags and two times.
	let id_at = tkhd + 4 + if trak[tkhd + 4] == 1 { 20 } else { 12 };
	for id in 2..200u32 {
		let mut trak = trak.to_vec();
		trak[id_at..id_at + 4].copy_from_slice(&id.to_be_bytes());
		tracks.extend(trak);
	}
	let many = boxed(b"moov", &tracks);
	let roomy = Limits {
		metadata: 1 << 20,
		..limits
	};
	assert_eq!(index_with(&many, roomy).unwrap().tracks.len(), 199);
	// With places for fragments taking up nearly all of the limit, the tracks no longer fit.
	let limits = Limits {
		metadata: many.len(),
		..limits
	};
	let mut crowded = boxed(b"mdat", b"x").repeat(many.len() / 16);
	crowded.extend(&many);
	assert!(matches!(
		index_with(&crowded, limits).unwrap_err(),
		Error::MetadataTooLarge { .. }
	));

	// Samples and media have limits of their own.
	let mut file = moov.to_vec();
	file.extend(fragment(1, 0, &[b"ab", b"cde"], Some(TICKS)).0);
	assert_eq!(index_with(&file, LIMITS).unwrap().tracks[0].samples.len(), 2);
	let error = index_with(&file, Limits { samples: 1, ..LIMITS }).unwrap_err();
	assert_eq!(error, Error::TooManyFileSamples(2));
	let error = index_with(&file, Limits { media: 4, ..LIMITS }).unwrap_err();
	assert_eq!(error, Error::TooLarge(FourCC::new(*b"mdat")));
}
