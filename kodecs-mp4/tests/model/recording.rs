//! Every bounded recording through [`Writer`], cut short at any step, including within its own
//! finish and within an earlier repair, and then recovered by [`Repair`].

use super::*;
use klaw::{Disabled, History, ReplayCx};
use kodecs_mp4::{
	Init,
	mp4::{Chapter, Finish, Index, Operation, Repair, Time, Writer},
};
use std::num::NonZeroU64;

/// The samples of each fragment.
const SAMPLES: [&[u8]; 2] = [b"ab", b"cde"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Append(Track),
	/// The process dies with this much of the next fragment in the file.
	Interrupt(Track, Part),
	/// The writer refuses a fragment without its `mdat`, which ends it.
	Reject,
	/// The writer refuses a list of too many chapters, which can be corrected.
	RejectChapters,
	/// Finish the file, dying after some of the plan's steps.
	Finish {
		chapters: bool,
		stop: Stop,
	},
	/// Repair the file, dying likewise.
	Repair(Stop),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Track {
	/// Declared at the start.
	First,
	/// Declared by an update with its first fragment.
	Late,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
	/// Half of a box header.
	Header,
	/// Half of the metadata.
	Moof,
	/// Everything but the last byte.
	Media,
}

/// How far a plan is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
	Never,
	/// After this many operations, or halfway through the next one.
	After(usize, bool),
}

struct Reference {
	/// Which track each complete fragment is for.
	fragments: Vec<Track>,
	/// What is left of the writer.
	writer: State,
	/// Whether a whole plan was applied, and whether it had chapters.
	finished: Option<bool>,
	/// Whether the writer's chapters are in the file in full.
	has_chapters: bool,
	repairs: usize,
	/// Coverage.
	corrected: bool,
	kept_chapters: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
	Open,
	Poisoned,
	Gone,
}

struct Model;

fn chapters(count: usize) -> Vec<Chapter<'static>> {
	(0..count)
		.map(|_| Chapter {
			time: Time {
				ticks: 0,
				scale: NonZeroU64::new(1000).unwrap(),
			},
			title: "one",
		})
		.collect()
}

/// Apply `plan` to `file`, up to `stop`, returning whether that was all of it, or refuse the history
/// where the plan has fewer steps.
fn apply(file: &mut Vec<u8>, plan: &Finish, stop: Stop) -> Result<bool, Disabled> {
	let operations: Vec<_> = plan.operations().collect();
	let (count, torn) = match stop {
		Stop::Never => (operations.len(), false),
		Stop::After(count, torn) if count < operations.len() => (count, torn),
		Stop::After(..) => return Err(Disabled),
	};
	for (index, operation) in operations.iter().take(count + usize::from(torn)).enumerate() {
		match *operation {
			Operation::Truncate(length) => {
				if index == count {
					return Err(Disabled);
				}
				file.truncate(length as usize);
			}
			Operation::Write(at, data) => {
				let data = if index == count { &data[..data.len() / 2] } else { data };
				let end = at as usize + data.len();
				file.resize(file.len().max(end), 0);
				file[at as usize..end].copy_from_slice(data);
			}
			Operation::Sync if index == count => return Err(Disabled),
			Operation::Sync => {}
			_ => unreachable!(),
		}
	}
	Ok(count == operations.len())
}

/// Read what a repair asks for, checking it stays within the file.
fn recover(file: &[u8]) -> Repair {
	let mut repair = Repair::new(file.len() as u64, LIMITS);
	while let Some(range) = repair.next_range() {
		repair.push(&file[range.start as usize..range.end as usize]).unwrap();
	}
	repair
}

/// A push of too few bytes ends a repair, whichever range it answers.
fn reject_each_range(file: &[u8], cx: &mut ReplayCx) {
	for failing in 0.. {
		let mut repair = Repair::new(file.len() as u64, LIMITS);
		for _ in 0..failing {
			let Some(range) = repair.next_range() else { return };
			repair.push(&file[range.start as usize..range.end as usize]).unwrap();
		}
		let Some(range) = repair.next_range() else { return };
		cx.require(repair.finish(&[]).is_err(), "an unfinished repair has no plan");
		let bytes = &file[range.start as usize..range.end as usize];
		cx.require(repair.push(&bytes[1..]).is_err(), "a repair takes whole ranges");
		cx.require(repair.next_range().is_none(), "poisoned next_range");
		cx.require(repair.push(bytes) == Err(POISONED), "poisoned push");
		cx.require(repair.finish(&[]).err() == Some(POISONED), "poisoned finish");
	}
}

/// The next fragment and any update that declares its track.
fn next(fragments: &[Track], track: Track) -> (Vec<u8>, Vec<u8>) {
	let id = if track == Track::First { 1 } else { 2 };
	let count = fragments.iter().filter(|it| **it == track).count() as u64;
	let at = count * u64::from(TICKS) * SAMPLES.len() as u64;
	let update = match track {
		// After its `ftyp`.
		Track::Late if count == 0 => init(id)[16..].to_vec(),
		_ => Vec::new(),
	};
	(fragment(id, at, &SAMPLES, Some(TICKS)).0, update)
}

/// Append `track`'s next fragment, returning the bytes to write.
fn append(writer: &mut Writer, fragments: &[Track], track: Track) -> Vec<u8> {
	let (bytes, update) = next(fragments, track);
	let mut out = writer.fragment(&bytes, &update).unwrap();
	out.extend(bytes);
	out
}

/// The file a recording of `fragments` makes when nothing goes wrong.
fn clean(fragments: &[Track], has_chapters: bool) -> Vec<u8> {
	let (mut writer, mut file) = Writer::new(&init(1), LIMITS, None).unwrap();
	for (index, track) in fragments.iter().enumerate() {
		file.extend(append(&mut writer, &fragments[..index], *track));
	}
	let plan = writer.finish(&chapters(usize::from(has_chapters))).unwrap();
	apply(&mut file, &plan, Stop::Never).unwrap();
	file
}

impl Reference {
	/// The complete file this should end as.
	fn expected(&self) -> Vec<u8> {
		clean(&self.fragments, self.has_chapters)
	}
}

/// Whether applying `plan` up to `stop` completes its first write, the trailer with any chapters.
fn writes_trailer(plan: &Finish, stop: Stop) -> bool {
	let trailer = plan
		.operations()
		.position(|it| matches!(it, Operation::Write(..)))
		.unwrap();
	match stop {
		Stop::Never => true,
		Stop::After(count, _) => count > trailer,
	}
}

/// The samples of a finished file are those of its fragments.
fn check_index(file: &[u8], it: &Reference, cx: &mut ReplayCx) {
	let index = Index::parse(file).unwrap();
	for (id, track) in [(1, Track::First), (2, Track::Late)] {
		let count = it.fragments.iter().filter(|it| **it == track).count() * SAMPLES.len();
		let samples = index
			.tracks
			.iter()
			.find(|it| it.id == id)
			.map_or(&[][..], |track| &track.samples);
		cx.require(samples.len() == count, "every complete fragment is kept");
		for (number, sample) in samples.iter().enumerate() {
			let start = sample.offset as usize;
			let data = &file[start..start + sample.size as usize];
			cx.require(data == SAMPLES[number % SAMPLES.len()], "samples keep their bytes");
			cx.require(
				sample.pts == number as u64 * u64::from(TICKS),
				"samples keep their times",
			);
		}
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		let stops = || {
			let after = (0..8).flat_map(|count| [false, true].map(|torn| Stop::After(count, torn)));
			[Stop::Never].into_iter().chain(after)
		};
		match it.writer {
			State::Open => {
				for track in [Track::First, Track::Late] {
					out.push(Event::Append(track));
					out.extend([Part::Header, Part::Moof, Part::Media].map(|part| Event::Interrupt(track, part)));
				}
				out.extend([Event::Reject, Event::RejectChapters]);
				for chapters in [false, true] {
					out.extend(stops().map(|stop| Event::Finish { chapters, stop }));
				}
			}
			State::Poisoned | State::Gone if it.repairs < 2 => out.extend(stops().map(Event::Repair)),
			State::Poisoned | State::Gone => {}
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let (mut writer, mut file) = Writer::new(&init(1), LIMITS, None).unwrap();
		let mut it = Reference {
			fragments: Vec::new(),
			writer: State::Open,
			finished: None,
			has_chapters: false,
			repairs: 0,
			corrected: false,
			kept_chapters: false,
		};
		let mut rejected = false;
		for &event in history {
			match event {
				Event::Append(track) => {
					file.extend(append(&mut writer, &it.fragments, track));
					it.fragments.push(track);
				}
				Event::Interrupt(track, part) => {
					let bytes = append(&mut writer, &it.fragments, track);
					let kept = match part {
						Part::Header => 4,
						Part::Moof => bytes.len() / 2,
						Part::Media => bytes.len() - 1,
					};
					file.extend(&bytes[..kept]);
					it.writer = State::Gone;
				}
				Event::Reject => {
					let (bytes, update) = next(&it.fragments, Track::First);
					cx.require(
						writer.fragment(&bytes[..20], &update).is_err(),
						"a cut fragment is refused",
					);
					cx.require(writer.fragment(&bytes, &update) == Err(POISONED), "poisoned fragment");
					cx.require(writer.finish(&[]).err() == Some(POISONED), "poisoned finish");
					it.writer = State::Poisoned;
				}
				Event::RejectChapters => {
					let bad = [Chapter {
						title: &"x".repeat(256),
						..chapters(1)[0]
					}];
					rejected |= !it.fragments.is_empty();
					let refused = writer.finish(&bad).is_err() && recover(&file).finish(&bad).is_err();
					cx.require(refused == !it.fragments.is_empty(), "an overlong title is refused");
				}
				Event::Finish {
					chapters: has_chapters,
					stop,
				} => {
					let plan = writer.finish(&chapters(usize::from(has_chapters))).unwrap();
					let recovered = recover(&file)
						.finish(&chapters(usize::from(has_chapters)))
						.unwrap()
						.unwrap();
					cx.require(
						recovered.operations().eq(plan.operations()),
						"a repair of the growing file plans the same finish",
					);
					if apply(&mut file, &plan, stop)? {
						it.finished = Some(has_chapters);
						it.corrected = rejected;
					}
					// A chapter lies outside an empty movie, so it is dropped.
					it.has_chapters = has_chapters && !it.fragments.is_empty() && writes_trailer(&plan, stop);
					it.writer = State::Gone;
				}
				Event::Repair(stop) => {
					it.repairs += 1;
					match recover(&file).finish(&[]).unwrap() {
						Some(plan) => {
							if apply(&mut file, &plan, stop)? {
								it.finished = Some(Init::parse(&file).unwrap().chapters.is_some());
								cx.require(
									it.finished == Some(it.has_chapters),
									"a repair keeps exactly the complete chapters",
								);
								it.kept_chapters |= it.finished == Some(true);
							}
						}
						// Nothing to do, so nothing to interrupt.
						None if stop != Stop::Never => return Err(Disabled),
						None => {
							let is_done = it.finished.is_some() || file == it.expected();
							cx.require(is_done, "only a finished file needs nothing");
						}
					}
				}
			}
		}
		// Whatever happened, one more repair recovers every complete fragment.
		reject_each_range(&file, cx);
		if let Some(plan) = recover(&file).finish(&[]).unwrap() {
			cx.require(it.finished.is_none(), "a finished file needs no repair");
			apply(&mut file, &plan, Stop::Never)?;
		}
		cx.require(
			file == it.expected(),
			"a recovered file is what the writer would have made",
		);
		cx.require(recover(&file).finish(&[]).unwrap().is_none(), "repair is idempotent");
		check_index(&file, &it, cx);
		Ok(it)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		(it.repairs == 2).then_some(()).ok_or("Stuck")
	}
}

#[test]
fn recordings_survive_any_interruption() {
	let started = std::time::Instant::now();
	let stats = klaw::history(Model)
		.up_to(4)
		.cover("both tracks finished", |_, it| {
			it.finished.is_some() && it.fragments.contains(&Track::First) && it.fragments.contains(&Track::Late)
		})
		.cover("chapters corrected", |_, it| it.corrected)
		.cover("a repair keeps written chapters", |_, it| it.kept_chapters)
		.cover("a repair after an interrupted one", |_, it| {
			it.repairs == 2 && it.finished.is_some()
		})
		.check()
		.unwrap()
		.stats;
	println!("recordings: {stats:?} in {:?}", started.elapsed());
}

/// Updates before a fragment share one metadata limit, however many boxes hold them.
#[test]
fn pending_updates_share_the_metadata_limit() {
	let update = init(2)[16..].to_vec();
	let wrapped = boxed(b"free", &update);
	let body = update.len() - 8;
	let limits = Limits {
		metadata: 3 * body,
		..LIMITS
	};
	let refused = Err(Error::TooLarge(FourCC::new(*b"moov")));
	let (bytes, _) = fragment(2, 0, &SAMPLES, Some(TICKS));
	let start = || Writer::new(&init(1), limits, None).unwrap();

	// At the limit, a second group of updates starts afresh after the fragment.
	let (mut writer, mut file) = start();
	for at in [0, 20] {
		let (bytes, _) = fragment(2, at, &SAMPLES, Some(TICKS));
		file.extend(writer.fragment(&bytes, &update.repeat(3)).unwrap());
		file.extend(bytes);
	}
	let mut repair = Repair::new(file.len() as u64, limits);
	while let Some(range) = repair.next_range() {
		repair.push(&file[range.start as usize..range.end as usize]).unwrap();
	}
	let plan = repair.finish(&[]).unwrap().unwrap();
	assert!(plan.operations().eq(writer.finish(&[]).unwrap().operations()));

	// The writer refuses what a repair would.
	let (mut writer, _) = start();
	assert_eq!(writer.fragment(&bytes, &update.repeat(4)).map(|_| ()), refused);

	// Thousands of updates are refused at the fourth one's header, before its body is read.
	let (_, mut file) = start();
	let first = file.len();
	file.extend(wrapped.repeat(5000));
	let mut repair = Repair::new(file.len() as u64, limits);
	let error = loop {
		let range = repair.next_range().unwrap();
		assert!(range.end as usize <= first + 3 * wrapped.len() + 24);
		if let Err(error) = repair.push(&file[range.start as usize..range.end as usize]) {
			break error;
		}
	};
	assert_eq!(Err(error), refused);
}
