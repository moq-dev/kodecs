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
