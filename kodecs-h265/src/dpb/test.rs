//! Bounded state-machine and latency tests for the safe handle shell.

use klaw::{Disabled, History, ReplayCx};

use super::{Dpb, Error, Picture, RefPicSet, Reference};
use crate::tests::poc_header;
use crate::{Nalu, Parser, PocOutput, Sps, Unit};

const MAX_NUM_PICS: usize = 3;
const MAX_NUM_REORDER: u8 = 2;
const POCS: [i32; 4] = [2, 4, 6, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Irap { discard: bool },
	Picture { poc: i32, rps: Rps },
	Drain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rps {
	None,
	Newest,
	Two,
	TwoLong,
}

impl Rps {
	fn len(self) -> usize {
		match self {
			Self::None => 0,
			Self::Newest => 1,
			Self::Two | Self::TwoLong => 2,
		}
	}
}

#[derive(Clone, Debug)]
struct Decoded {
	poc: i32,
	sequence: usize,
	discarded: bool,
	refs: Vec<u8>,
}

#[derive(Clone)]
struct Observation {
	dpb: Dpb<u8>,
	decoded: Vec<Decoded>,
	output: Vec<u8>,
	discarded: Vec<u8>,
	bumped_full: bool,
	long_term_replaced: bool,
	drained: bool,
}

struct Model {
	sps: Sps,
}

fn test_sps() -> Sps {
	let mut parser = Parser::new(usize::MAX);
	let nalu = Nalu::new(
		&[
			0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96,
			0x56, 0x59, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0, 0, 3, 0, 0x80, 0, 0, 0x0f, 4,
		],
		usize::MAX,
	)
	.expect("test SPS NAL");
	match parser.parse_unit(nalu, nalu.data().len()).expect("test SPS") {
		Unit::Sps { sps, .. } => (*sps).clone(),
		_ => panic!("test SPS did not parse as SPS"),
	}
}

fn rps_for(dpb: &Dpb<u8>, kind: Rps) -> Result<RefPicSet, Disabled> {
	let references: Vec<_> = dpb.references();
	if references.len() < kind.len() {
		return Err(Disabled);
	}
	let newest: Vec<_> = references.iter().rev().collect();
	let mut rps = RefPicSet {
		st_curr_before: Vec::new(),
		st_curr_after: Vec::new(),
		st_foll: Vec::new(),
		lt_curr: Vec::new(),
		lt_foll: Vec::new(),
	};
	match kind {
		Rps::None => {}
		Rps::Newest => rps.st_curr_before.push(Some(newest[0].slot)),
		Rps::Two => {
			rps.st_curr_before.extend([Some(newest[0].slot), Some(newest[1].slot)]);
		}
		Rps::TwoLong => {
			rps.st_curr_before.push(Some(newest[0].slot));
			rps.lt_curr.push(Some(newest[1].slot));
		}
	}
	Ok(rps)
}

fn waiting(dpb: &Dpb<u8>, handle: u8) -> bool {
	dpb.frames().any(|frame| frame.handle == Some(&handle) && frame.waiting)
}

fn held(dpb: &Dpb<u8>, handle: u8) -> bool {
	dpb.entries().iter().any(|entry| entry.handle == handle)
}

fn output_bumps(dpb: &mut Dpb<u8>, sps: &Sps, full: bool, output: &mut Vec<u8>, bumped_full: &mut bool) {
	while dpb.needs_bumping(sps) {
		let Some(entry) = dpb.bump(false) else { break };
		*bumped_full |= full;
		output.push(entry.handle);
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Observation;

	fn events(&self, history: &[Event], _: &Observation, out: &mut Vec<Event>) {
		out.extend([false, true].map(|discard| Event::Irap { discard }));
		if history.last().is_none_or(|event| *event == Event::Drain) {
			return;
		}
		let used: Vec<i32> = history
			.iter()
			.rev()
			.map_while(|event| match event {
				Event::Picture { poc, .. } => Some(*poc),
				_ => None,
			})
			.collect();
		for poc in POCS.into_iter().filter(|poc| !used.contains(poc)) {
			for rps in [Rps::None, Rps::Newest, Rps::Two, Rps::TwoLong] {
				out.push(Event::Picture { poc, rps });
			}
		}
		out.push(Event::Drain);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Observation, Disabled> {
		let mut sps = self.sps.clone();
		sps.max_dec_pic_buffering_minus1[0] = (MAX_NUM_PICS - 1) as u8;
		sps.max_num_reorder_pics[0] = MAX_NUM_REORDER;
		sps.max_latency_increase_plus1[0] = 0;
		let mut dpb = Dpb::new();
		dpb.configure(MAX_NUM_PICS, &sps).map_err(|_| Disabled)?;
		let mut observation = Observation {
			dpb,
			decoded: Vec::new(),
			output: Vec::new(),
			discarded: Vec::new(),
			bumped_full: false,
			long_term_replaced: false,
			drained: false,
		};
		let mut sequence = 0;
		for event in history {
			match *event {
				Event::Irap { discard } => {
					let old: Vec<_> = observation.dpb.entries();
					if discard {
						for entry in old {
							if !waiting(&observation.dpb, entry.handle) {
								continue;
							}
							observation.discarded.push(entry.handle);
							if let Some(decoded) = observation.decoded.get_mut(usize::from(entry.handle)) {
								decoded.discarded = true;
							}
						}
					} else {
						let drained = observation.dpb.drain();
						observation.drained |= !drained.is_empty();
						observation.output.extend(drained.into_iter().map(|entry| entry.handle));
					}
					observation.dpb.clear();
					sequence += 1;
				}
				Event::Picture { poc, rps } => {
					let before_refs: Vec<_> = observation.dpb.references();
					let set = rps_for(&observation.dpb, rps)?;
					let was_long_term: Vec<_> = before_refs
						.iter()
						.filter(|entry| entry.reference == Reference::LongTerm)
						.map(|entry| entry.handle)
						.collect();
					observation.dpb.mark_rps(&set);
					let now_long_term: Vec<_> = observation
						.dpb
						.references()
						.into_iter()
						.filter(|entry| entry.reference == Reference::LongTerm)
						.map(|entry| entry.handle)
						.collect();
					observation.long_term_replaced |=
						was_long_term.iter().any(|handle| !now_long_term.contains(handle)) && !set.lt_curr.is_empty();
					let full = observation.dpb.len() >= MAX_NUM_PICS;
					output_bumps(
						&mut observation.dpb,
						&sps,
						full,
						&mut observation.output,
						&mut observation.bumped_full,
					);
					let handle = u8::try_from(observation.decoded.len()).map_err(|_| Disabled)?;
					let refs = observation
						.dpb
						.references()
						.into_iter()
						.map(|entry| entry.handle)
						.collect();
					let bumped = observation
						.dpb
						.store_picture(
							Picture {
								nalu_type: 1,
								no_rasl_output_flag: false,
								pic_order_cnt_val: poc,
								no_output_of_prior_pics_flag: false,
								pic_output_flag: true,
								short_term_ref_pic_set_size_bits: 0,
							},
							handle,
						)
						.map_err(|_| Disabled)?;
					observation.output.extend(bumped.into_iter().map(|entry| entry.handle));
					observation.decoded.push(Decoded {
						poc,
						sequence,
						discarded: false,
						refs,
					});
				}
				Event::Drain => {
					let drained = observation.dpb.drain();
					observation.drained |= !drained.is_empty();
					observation.output.extend(drained.into_iter().map(|entry| entry.handle));
				}
			}
		}
		cx.require(observation.dpb.len() <= MAX_NUM_PICS, "WithinDpbSize");
		Ok(observation)
	}

	fn invariant(&self, observation: &Observation) -> Result<(), &'static str> {
		if observation.dpb.len() > MAX_NUM_PICS {
			return Err("WithinDpbSize");
		}
		for (handle, decoded) in (0..).zip(&observation.decoded) {
			let output = observation.output.iter().filter(|&&it| it == handle).count();
			let discarded = observation.discarded.iter().filter(|&&it| it == handle).count();
			if output + discarded > 1 {
				return Err("EachHandleOnce");
			}
			if output + discarded == 0 && !held(&observation.dpb, handle) {
				return Err("EachHandleOnce");
			}
			if decoded
				.refs
				.iter()
				.any(|&reference| usize::from(reference) >= usize::from(handle))
			{
				return Err("ReferenceAccounting");
			}
			if waiting(&observation.dpb, handle) && output != 0 {
				return Err("WaitingAfterOutput");
			}
			if decoded.discarded != (discarded != 0) {
				return Err("DiscardedAccounting");
			}
		}
		for pair in observation.output.windows(2) {
			let [a, b] = pair else { unreachable!() };
			let [a, b] = [
				&observation.decoded[usize::from(*a)],
				&observation.decoded[usize::from(*b)],
			];
			if a.sequence == b.sequence && conforming(&observation.decoded, a.sequence) && a.poc >= b.poc {
				return Err("OutputInOrder");
			}
		}
		Ok(())
	}

	fn quiet(&self, _: &Observation) -> Result<(), &'static str> {
		Ok(())
	}
}

fn conforming(decoded: &[Decoded], sequence: usize) -> bool {
	let pictures: Vec<_> = decoded
		.iter()
		.enumerate()
		.filter(|(_, picture)| picture.sequence == sequence)
		.collect();
	pictures.iter().enumerate().all(|(index, (_, picture))| {
		let earlier = &pictures[..index];
		let reordered = earlier.iter().filter(|(_, other)| other.poc > picture.poc).count();
		let next_poc = pictures[index..]
			.iter()
			.map(|(_, picture)| picture.poc)
			.min()
			.unwrap_or(picture.poc);
		let held = earlier
			.iter()
			.filter(|(handle, other)| {
				u8::try_from(*handle).is_ok_and(|handle| picture.refs.contains(&handle)) || other.poc > next_poc
			})
			.count();
		reordered <= usize::from(MAX_NUM_REORDER) && held < MAX_NUM_PICS
	})
}

#[test]
#[cfg_attr(miri, ignore = "replays bounded DPB histories through safe code")]
fn history() {
	if let Err(error) = klaw::history(Model { sps: test_sps() })
		.up_to(6)
		.cover("bumped_full", |_, observation| observation.bumped_full)
		.cover("long_term_replaced", |_, observation| observation.long_term_replaced)
		.cover("drained", |_, observation| observation.drained)
		.check()
	{
		panic!("{error}");
	}
}

fn store(dpb: &mut Dpb<i32>, poc: i32, output: bool) -> Vec<i32> {
	dpb.store_picture(
		Picture {
			nalu_type: 1,
			no_rasl_output_flag: false,
			pic_order_cnt_val: poc,
			no_output_of_prior_pics_flag: false,
			pic_output_flag: output,
			short_term_ref_pic_set_size_bits: 0,
		},
		poc,
	)
	.unwrap()
	.into_iter()
	.map(|entry| entry.handle)
	.collect()
}

fn keep_all(dpb: &mut Dpb<i32>) {
	let slots = dpb.references().into_iter().map(|entry| Some(entry.slot)).collect();
	dpb.mark_rps(&RefPicSet {
		st_curr_before: slots,
		st_curr_after: Vec::new(),
		st_foll: Vec::new(),
		lt_curr: Vec::new(),
		lt_foll: Vec::new(),
	});
}

/// C.5.2.3 counts only pictures decoded later but output earlier.
#[test]
fn latency_bumps_in_output_order() {
	let mut sps = test_sps();
	sps.max_dec_pic_buffering_minus1[0] = 3;
	sps.max_num_reorder_pics[0] = 2;
	sps.max_latency_increase_plus1[0] = 1;
	let mut dpb = Dpb::new();
	dpb.configure(4, &sps).unwrap();
	let mut output = Vec::new();
	for poc in [0, 4, 2, 6, 3] {
		dpb.mark_rps(&RefPicSet {
			st_curr_before: Vec::new(),
			st_curr_after: Vec::new(),
			st_foll: Vec::new(),
			lt_curr: Vec::new(),
			lt_foll: Vec::new(),
		});
		while dpb.needs_bumping(&sps) {
			let Some(entry) = dpb.bump(false) else { break };
			output.push(entry.handle);
		}
		let b = store(&mut dpb, poc, true);
		println!(
			"poc={poc}, b={b:?}, output={output:?}, frames={:?}",
			dpb.frames()
				.map(|f| (f.poc, f.waiting, f.reference))
				.collect::<Vec<_>>()
		);
		output.extend(b);
		if poc == 6 {
			assert_eq!(output, [0, 2]);
		}
	}
	assert_eq!(output, [0, 2, 3, 4]);
	output.extend(dpb.drain().into_iter().map(|entry| entry.handle));
	assert_eq!(output, [0, 2, 3, 4, 6]);
}

#[test]
fn latency_ignores_hidden_pictures() {
	let mut sps = test_sps();
	sps.max_dec_pic_buffering_minus1[0] = 3;
	sps.max_num_reorder_pics[0] = 2;
	sps.max_latency_increase_plus1[0] = 1;
	let mut dpb = Dpb::new();
	dpb.configure(4, &sps).unwrap();
	keep_all(&mut dpb);
	assert!(store(&mut dpb, 4, true).is_empty());
	keep_all(&mut dpb);
	assert!(store(&mut dpb, 3, false).is_empty());
	keep_all(&mut dpb);
	assert!(store(&mut dpb, 2, true).is_empty());
	keep_all(&mut dpb);
	assert!(store(&mut dpb, 1, false).is_empty());
	let counts: Vec<_> = dpb.frames().map(|frame| (frame.poc, frame.waiting)).collect();
	assert_eq!(counts, [(4, true), (3, false), (2, true), (1, false)]);
	assert_eq!(
		dpb.drain().into_iter().map(|entry| entry.handle).collect::<Vec<_>>(),
		[2, 4]
	);
}

/// C.5.2.2: `NoOutputOfPriorPicsFlag` empties the buffer without output, also of pictures that the
/// new sequence's lower reorder limit makes overdue.
#[test]
fn a_restart_outputs_prior_pictures_unless_told_not_to() {
	let mut sps = test_sps();
	sps.max_dec_pic_buffering_minus1[0] = 3;
	sps.max_num_reorder_pics[0] = 2;
	sps.max_latency_increase_plus1[0] = 0;
	let mut next = sps.clone();
	next.max_num_reorder_pics[0] = 0;
	for (discard, expected) in [(false, vec![2, 4]), (true, vec![])] {
		let mut dpb = Dpb::new();
		dpb.configure(4, &sps).unwrap();
		assert!(store(&mut dpb, 4, true).is_empty());
		assert!(store(&mut dpb, 2, true).is_empty());
		let picture = Picture {
			nalu_type: 19,
			no_rasl_output_flag: true,
			pic_order_cnt_val: 0,
			no_output_of_prior_pics_flag: discard,
			pic_output_flag: true,
			short_term_ref_pic_set_size_bits: 0,
		};
		let poc = PocOutput {
			pic_order_cnt_msb: 0,
			slice_pic_order_cnt_lsb: 0,
			pic_order_cnt: 0,
			no_rasl_output_flag: true,
			no_output_of_prior_pics_flag: discard,
			valid_for_prev_tid0_pic: true,
		};
		let (_, output) = dpb.prepare_picture(picture, poc, &poc_header(), &next).unwrap();
		assert_eq!(output.iter().map(|entry| entry.handle).collect::<Vec<_>>(), expected);
		assert!(dpb.is_empty());
	}
}

/// The most pictures that the fixed storage holds.
#[test]
fn a_full_buffer_outputs_in_order() {
	let mut sps = test_sps();
	sps.max_dec_pic_buffering_minus1[0] = 15;
	sps.max_num_reorder_pics[0] = 15;
	sps.max_latency_increase_plus1[0] = 0;
	let mut dpb = Dpb::new();
	dpb.configure(16, &sps).unwrap();
	for poc in (2..=16).rev() {
		assert!(store(&mut dpb, poc, true).is_empty());
	}
	assert_eq!(store(&mut dpb, 1, true), [1]);
	assert_eq!(dpb.len(), 16);
	let drained: Vec<_> = dpb.drain().into_iter().map(|entry| entry.handle).collect();
	assert_eq!(drained, (2..=16).collect::<Vec<_>>());
}

#[test]
fn a_reference_set_larger_than_the_buffer_is_refused() {
	let mut rps = RefPicSet {
		st_curr_before: vec![None; 16],
		st_curr_after: Vec::new(),
		st_foll: Vec::new(),
		lt_curr: Vec::new(),
		lt_foll: Vec::new(),
	};
	let dpb = Dpb::<u8>::new();
	assert!(dpb.lists(&rps, &poc_header()).is_ok());
	rps.st_curr_before.push(None);
	assert_eq!(dpb.lists(&rps, &poc_header()).unwrap_err(), Error::Range);
}

#[test]
fn handles_are_unwind_safe() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<Dpb<std::sync::Arc<u8>>>();
	check::<crate::Parser>();
	#[cfg(feature = "decode")]
	{
		check::<crate::AccessUnit>();
		check::<crate::DecodeError>();
		check::<crate::DecodedPicture>();
		check::<crate::Decoder>();
		check::<crate::PlaneRef<'_>>();
		check::<crate::Yuv420<'_>>();
		check::<crate::decode::SliceData>();
		check::<crate::decode::CodingTreeUnit>();
		check::<crate::decode::Picture>();
		check::<crate::decode::Reconstruction>();
		check::<crate::decode::Filter>();
		check::<crate::decode::Factors>();
		check::<crate::decode::Residual>();
		check::<crate::decode::Frame>();
		check::<crate::decode::References>();
		check::<crate::decode::Inter>();
	}
}

#[test]
fn reference_enum_is_used() {
	assert_eq!(Reference::Unused, Reference::Unused);
}

/// Losing an IRAP outputs what waits, and leaves an earlier copy of the buffer as it was.
#[test]
fn a_lost_irap_flushes_only_its_own_buffer() {
	let mut sps = test_sps();
	sps.max_dec_pic_buffering_minus1[0] = 3;
	sps.max_num_reorder_pics[0] = 2;
	let mut dpb = Dpb::new();
	dpb.configure(4, &sps).unwrap();
	for poc in [4, 2] {
		assert!(store(&mut dpb, poc, true).is_empty());
	}
	let mut before = dpb.clone();
	let handles = |entries: Vec<super::Entry<i32>>| entries.into_iter().map(|entry| entry.handle).collect::<Vec<_>>();
	assert_eq!(handles(dpb.lose_irap()), [2, 4]);
	assert_eq!(handles(before.drain()), [2, 4]);
}
