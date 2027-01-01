//! Every bounded picture sequence replayed through the real [`Dpb`] the way a decoder drives it,
//! checked with `klaw::history`.
//!
//! Rattle proves the numbers. This checks the handles, which the Rust around it moves.

use klaw::{Disabled, History, ReplayCx};

use super::super::{Dpb, Late, Limits, Mark, Picture};
use crate::syntax::{Error, Marking, Mmco};

/// Frame buffers, one more than the references sliding-window marking keeps, and a declared
/// reordering that a sequence may exceed.
const LIMITS: Limits = Limits {
	size: 3,
	references: 2,
	reorder: 1,
	// Few enough that a sequence wraps.
	max_frame_num: 4,
	lsb: true,
};

/// The order counts a non-IDR frame takes, each at most once per sequence.
const POCS: [i32; 4] = [2, 4, 6, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// An IDR frame at order count 0, after clearing the buffer (`no_output_of_prior_pics_flag`)
	/// or flushing it, marked long-term (`long_term_reference_flag`) or short-term.
	Idr { discard: bool, long_term: bool },
	/// A non-IDR frame at order count `poc`, marked by `op`.
	Frame { poc: i32, op: Op },
	/// A frame that a gap in `frame_num` implies.
	Infer,
	/// The end of the stream, or a reset.
	Flush,
}

/// How a non-IDR frame marks the references (8.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
	/// Not a reference (`nal_ref_idc` 0).
	None,
	Sliding,
	/// Of the picture number before the current one, or of `LongTermFrameIdx` 0.
	Adaptive(Mmco),
}

const FORGET_ALL: Op = Op::Adaptive(Mmco::ForgetAll);

/// Which events a search offers.
struct Model {
	late: Late,
	/// The IDR frames, as `(discard, long_term)`.
	idrs: &'static [(bool, bool)],
	ops: &'static [Op],
	/// Offer every unused order count, so frames reorder, or only the next one up.
	reorder: bool,
	/// Offer inferred frames.
	infer: bool,
}

/// What became of a decoded frame's handle besides output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
	/// Output, or still waiting to be.
	Live,
	/// Dropped by an IDR picture with `no_output_of_prior_pics_flag`.
	Discarded,
	/// Refused by its marking, so never stored.
	Unmarked,
	/// Marked, but there were too many references to store it.
	Unstored,
	/// Refused by its order.
	Late,
}

struct Decoded {
	/// Its order count once marked, which `memory_management_control_operation` 5 sets to 0.
	poc: i32,
	/// The sequence it belongs to, counting IDRs, `memory_management_control_operation` 5 frames,
	/// and flushes.
	sequence: usize,
	fate: Fate,
}

struct Observation {
	dpb: Dpb<u8>,
	/// Each frame's handle is its index.
	decoded: Vec<Decoded>,
	out: Vec<u8>,
	sequence: usize,
	/// `PrevRefFrameNum`.
	previous: u32,
	/// A flush output something.
	flushed: bool,
}

impl Observation {
	fn flush(&mut self) {
		let before = self.out.len();
		self.dpb.flush(&mut self.out);
		self.flushed |= self.out.len() > before;
		self.sequence += 1;
	}

	/// Decodes a frame marked by `marking`, if it is a reference.
	fn frame(&mut self, frame_num: u32, poc: i32, marking: Option<&Marking>) {
		let handle = u8::try_from(self.decoded.len()).expect("a short history");
		let marked = marking.map_or(Ok(Mark::Unused), |marking| self.dpb.mark(frame_num, marking));
		let reset = matches!(marking, Some(Marking::Adaptive(ops)) if ops.contains(&Mmco::ForgetAll));
		let (frame_num, poc) = if reset { (0, 0) } else { (frame_num, poc) };
		if reset {
			self.flush();
		}
		let fate = match marked {
			Err(_) => Fate::Unmarked,
			Ok(mark) => {
				if mark != Mark::Unused {
					self.previous = frame_num;
				}
				let picture = Picture { frame_num, poc, mark };
				match self.dpb.store(picture, Some(handle), &mut self.out) {
					Ok(()) => Fate::Live,
					Err(Error::Order) => Fate::Late,
					Err(_) => Fate::Unstored,
				}
			}
		};
		self.decoded.push(Decoded {
			poc,
			sequence: self.sequence,
			fate,
		});
	}

	fn has(&self, fate: Fate) -> bool {
		self.decoded.iter().any(|it| it.fate == fate)
	}
}

/// The order counts the sequence at the end of `history` has used.
fn used(history: &[Event]) -> Vec<i32> {
	history
		.iter()
		.rev()
		.take_while(|event| {
			!matches!(
				event,
				Event::Idr { .. } | Event::Flush | Event::Frame { op: FORGET_ALL, .. }
			)
		})
		.filter_map(|event| match event {
			Event::Frame { poc, .. } => Some(*poc),
			_ => None,
		})
		.collect()
}

impl History for Model {
	type Event = Event;
	type Observation = Observation;

	fn events(&self, history: &[Event], _: &Self::Observation, out: &mut Vec<Event>) {
		let idrs = self.idrs.iter();
		out.extend(idrs.map(|&(discard, long_term)| Event::Idr { discard, long_term }));
		// A stream starts, and starts over after a flush, at an IDR picture.
		if history.last().is_none_or(|event| *event == Event::Flush) {
			return;
		}
		let used = used(history);
		let top = used.iter().copied().max().unwrap_or(0);
		let pocs = POCS
			.into_iter()
			.filter(|poc| !used.contains(poc) && (self.reorder || *poc > top))
			.take(if self.reorder { POCS.len() } else { 1 });
		for (i, poc) in pocs.enumerate() {
			// The order count of a frame that resets it makes no difference.
			let ops = self.ops.iter().filter(|&&op| i == 0 || op != FORGET_ALL);
			out.extend(ops.map(|&op| Event::Frame { poc, op }));
		}
		out.extend(self.infer.then_some(Event::Infer));
		out.push(Event::Flush);
	}

	fn replay(&self, history: &[Event], _: &mut ReplayCx) -> Result<Observation, Disabled> {
		let mut dpb = Dpb::new(self.late);
		dpb.configure(&LIMITS);
		let mut obs = Observation {
			dpb,
			decoded: Vec::new(),
			out: Vec::new(),
			sequence: 0,
			previous: 0,
			flushed: false,
		};
		for &event in history {
			let next = (obs.previous + 1) % LIMITS.max_frame_num;
			match event {
				Event::Idr { discard, long_term } => {
					if discard {
						for frame in obs.dpb.frames().filter(|frame| frame.waiting) {
							let handle = *frame.handle.expect("a waiting frame has a handle");
							obs.decoded[usize::from(handle)].fate = Fate::Discarded;
						}
						obs.dpb.clear();
						obs.sequence += 1;
					} else {
						obs.flush();
					}
					obs.frame(0, 0, Some(&Marking::Idr(discard, long_term)));
				}
				Event::Frame { poc, op } => {
					let marking = match op {
						Op::None => None,
						Op::Sliding => Some(Marking::Sliding),
						Op::Adaptive(op) => Some(Marking::Adaptive(vec![op])),
					};
					obs.frame(next, poc, marking.as_ref());
				}
				Event::Infer => {
					if obs.dpb.infer(next, 0, &mut obs.out).is_ok() {
						obs.previous = next;
					}
				}
				Event::Flush => obs.flush(),
			}
		}
		Ok(obs)
	}

	fn invariant(&self, obs: &Observation) -> Result<(), &'static str> {
		let frames: Vec<_> = obs.dpb.frames().collect();
		if frames.len() > LIMITS.size {
			return Err("WithinSize");
		}
		// It grows only until every frame may wait.
		let shortfall = obs.dpb.shortfall();
		if LIMITS.reorder + shortfall > LIMITS.size || self.late == Late::Refuse && shortfall > 0 {
			return Err("BoundedShortfall");
		}
		let references = frames.iter().filter(|frame| frame.mark != Mark::Unused);
		if references.count() > LIMITS.references {
			return Err("WithinReferences");
		}
		// Each handle leaves exactly once, by output, discard, or refusal, or still waits.
		for (handle, decoded) in (0..).zip(&obs.decoded) {
			let outputs = obs.out.iter().filter(|&&out| out == handle).count();
			let waiting = frames
				.iter()
				.filter(|it| it.waiting && it.handle == Some(&handle))
				.count();
			let gone = usize::from(decoded.fate != Fate::Live);
			if outputs + waiting + gone != 1 {
				return Err("EachHandleOnce");
			}
		}
		for (i, frame) in frames.iter().enumerate() {
			if frame.waiting && frame.handle.is_none() {
				return Err("WaitingHasHandle");
			}
			// Each handle is still with the picture it came with.
			if let Some(&handle) = frame.handle {
				if frame.poc != obs.decoded[usize::from(handle)].poc {
					return Err("HandleOfItsFrame");
				}
				if frames[..i].iter().any(|other| other.handle == frame.handle) {
					return Err("UniqueHandle");
				}
			}
			if matches!(frame.mark, Mark::Long(_)) && frames[..i].iter().any(|other| other.mark == frame.mark) {
				return Err("UniqueLongTermFrameIdx");
			}
			let short = |it: &super::super::Frame<'_, u8>| it.mark == Mark::Short && it.frame_num == frame.frame_num;
			if short(frame) && frames[..i].iter().any(short) {
				return Err("UniqueShortFrameNum");
			}
		}
		// Output follows order counts within a sequence, unless it tolerates one that reorders
		// further than declared.
		for pair in obs.out.windows(2) {
			let [a, b] = [pair[0], pair[1]].map(|handle| &obs.decoded[usize::from(handle)]);
			let ordered = self.late == Late::Refuse || conforming(&obs.decoded, a.sequence);
			if a.sequence > b.sequence || a.sequence == b.sequence && ordered && a.poc >= b.poc {
				return Err("OutputInOrder");
			}
		}
		// Only a sequence that reorders too far has late pictures.
		let late = |it: &Decoded| it.fate == Fate::Late;
		if obs
			.decoded
			.iter()
			.any(|it| late(it) && (self.late == Late::Tolerate || conforming(&obs.decoded, it.sequence)))
		{
			return Err("LateOnlyPastTheLimit");
		}
		Ok(())
	}

	fn quiet(&self, _: &Observation) -> Result<(), &'static str> {
		Ok(())
	}
}

/// Whether no frame of `sequence` follows more frames in output order than the limits declare.
fn conforming(decoded: &[Decoded], sequence: usize) -> bool {
	let pocs: Vec<i32> = decoded
		.iter()
		.filter(|it| it.sequence == sequence && !matches!(it.fate, Fate::Unmarked | Fate::Unstored))
		.map(|it| it.poc)
		.collect();
	pocs.iter()
		.enumerate()
		.all(|(i, poc)| pocs[..i].iter().filter(|earlier| *earlier > poc).count() <= LIMITS.reorder)
}

/// Frames reordering within and past the declared limit, sliding-window marked or not, across IDR
/// pictures and `memory_management_control_operation` 5.
fn reordering(late: Late) {
	let model = Model {
		late,
		idrs: &[(false, false), (true, false)],
		ops: &[Op::None, Op::Sliding, FORGET_ALL],
		reorder: true,
		infer: false,
	};
	let search = klaw::history(model)
		.up_to(6)
		.cover("flushed", |_, obs| obs.flushed)
		.cover("discarded", |_, obs| obs.has(Fate::Discarded))
		.cover("reordered", |_, obs| obs.out.windows(2).any(|pair| pair[0] > pair[1]));
	let search = match late {
		Late::Refuse => search.cover("late", |_, obs| obs.has(Fate::Late)),
		Late::Tolerate => search.cover("late", |_, obs| {
			(0..=obs.sequence).any(|sequence| !conforming(&obs.decoded, sequence))
		}),
	};
	if let Err(err) = search.check() {
		panic!("{err}");
	}
}

#[test]
fn reordering_refusing_late_pictures() {
	reordering(Late::Refuse);
}

#[test]
fn reordering_tolerating_late_pictures() {
	reordering(Late::Tolerate);
}

/// Every marking, valid or not, on frames in output order.
#[test]
fn marking() {
	let model = Model {
		late: Late::Refuse,
		idrs: &[(false, false), (false, true), (true, false)],
		ops: &[
			Op::None,
			Op::Sliding,
			Op::Adaptive(Mmco::ForgetShort(0)),
			Op::Adaptive(Mmco::ForgetLong(0)),
			Op::Adaptive(Mmco::ShortToLong(0, 0)),
			Op::Adaptive(Mmco::MaxLong(0)),
			FORGET_ALL,
			Op::Adaptive(Mmco::CurrentToLong(0)),
		],
		reorder: false,
		infer: true,
	};
	if let Err(err) = klaw::history(model)
		.up_to(6)
		.cover("flushed", |_, obs| obs.flushed)
		.cover("unmarked", |_, obs| obs.has(Fate::Unmarked))
		.cover("unstored", |_, obs| obs.has(Fate::Unstored))
		.cover("inferred", |_, obs| {
			obs.dpb.frames().any(|frame| frame.handle.is_none())
		})
		.cover("wrapped", |_, obs| {
			let short: Vec<_> = obs.dpb.frames().filter(|frame| frame.mark == Mark::Short).collect();
			short.windows(2).any(|pair| pair[0].frame_num > pair[1].frame_num)
		})
		.cover("long_term", |_, obs| {
			obs.dpb.frames().any(|frame| matches!(frame.mark, Mark::Long(_)))
		})
		.check()
	{
		panic!("{err}");
	}
}
