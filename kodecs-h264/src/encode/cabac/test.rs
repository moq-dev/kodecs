use super::*;
use crate::decode::tables;
use crate::rng::Rng;

/// One entry of a row's list: a context's index over its bin, or up to 8 bypass bins.
type Op = u16;

/// The terminating bin's `ctxIdx`, which has no state.
const TERMINATE: usize = CONTEXTS;
/// `end_of_slice_flag` of a macroblock another follows.
const MORE: Op = (TERMINATE as Op) << 1;
/// `mb_type`'s terminating bin of 1, then the next `I_PCM` macroblock's samples.
const PCM: Op = MORE | 1;
/// Marks bypass bins, whose count is in bits 8 to 11 and which fill the low byte.
const BYPASS: Op = 0x8000;
/// Marks a macroblock's QP, in the low 6 bits, and whether the one before codes its own too.
const QP: Op = 0x4000;
const AFTER_QP: Op = 64;

/// Independent bin lists for the arithmetic decoder oracle.
#[derive(Default)]
struct Bins {
	ops: Vec<Op>,
	pcm: Vec<[u8; 384]>,
}

impl Bins {
	fn row(&self) -> RowBins {
		RowBins(api::RowBins::from_bins(self.ops.clone(), self.pcm.clone()))
	}

	fn decision(&mut self, context: usize, bin: bool) {
		self.ops.push((context as Op) << 1 | Op::from(bin));
	}

	/// The low `count` bits of `value` as bypass bins, the highest first.
	fn bypass(&mut self, mut count: u32, value: u32) {
		while count > 0 {
			let n = count.min(8);
			count -= n;
			self.ops
				.push(BYPASS | (n as Op) << 8 | (value >> count & ((1 << n) - 1)) as Op);
		}
	}
}

/// The decoding engine as 9.3.1.2 and 9.3.3.2 write it, a bit at a time, apart from the decoder's own.
struct Spec<'a> {
	data: &'a [u8],
	at: usize,
	range: u32,
	offset: u32,
	/// `pStateIdx` and `valMPS`.
	contexts: Vec<(usize, bool)>,
}

impl<'a> Spec<'a> {
	fn new(data: &'a [u8], at: usize, p: bool, qp: i32) -> Self {
		let contexts = tables::CABAC_INIT.iter().chain(&tables::CABAC_INIT_8X8).map(|init| {
			let (m, n) = init[usize::from(p)];
			let pre = (((i32::from(m) * qp.clamp(0, 51)) >> 4) + i32::from(n)).clamp(1, 126);
			if pre <= 63 {
				(63 - pre as usize, false)
			} else {
				(pre as usize - 64, true)
			}
		});
		let mut spec = Self {
			data,
			at,
			range: 0,
			offset: 0,
			contexts: contexts.collect(),
		};
		spec.start();
		spec
	}

	fn bit(&mut self) -> u32 {
		let bit = self.data[self.at / 8] >> (7 - self.at % 8) & 1;
		self.at += 1;
		bit.into()
	}

	fn start(&mut self) {
		self.range = 510;
		self.offset = (0..9).fold(0, |offset, _| offset << 1 | self.bit());
	}

	fn renormalise(&mut self) {
		while self.range < 256 {
			self.range <<= 1;
			self.offset = self.offset << 1 | self.bit();
		}
	}

	fn decision(&mut self, i: usize) -> bool {
		let (state, mps) = self.contexts[i];
		let lps = u32::from(tables::RANGE_LPS[state][(self.range >> 6 & 3) as usize]);
		self.range -= lps;
		let bin = if self.offset >= self.range {
			self.offset -= self.range;
			self.range = lps;
			self.contexts[i] = (tables::TRANS_LPS[state].into(), mps ^ (state == 0));
			!mps
		} else {
			self.contexts[i].0 = tables::TRANS_MPS[state].into();
			mps
		};
		self.renormalise();
		bin
	}

	fn bypass(&mut self) -> bool {
		self.offset = self.offset << 1 | self.bit();
		let bin = self.offset >= self.range;
		if bin {
			self.offset -= self.range;
		}
		bin
	}

	fn terminate(&mut self) -> bool {
		self.range -= 2;
		let end = self.offset >= self.range;
		if !end {
			self.renormalise();
		}
		end
	}
}

/// The packed tables are the decoder's.
#[test]
fn tables_match() {
	for state in 0..64 {
		assert_eq!(
			std::array::from_fn(|q| api::transition((state << 1) as u8, q as u32, false).0 as u8),
			tables::RANGE_LPS[state],
			"state {state}"
		);
		// No context reaches state 63.
		for mps in 0..if state == 63 { 0 } else { 2 } {
			let next: [u8; 2] = std::array::from_fn(|bin| api::transition((state << 1 | mps) as u8, 0, bin != 0).1);
			assert_eq!(next[mps], tables::TRANS_MPS[state] << 1 | mps as u8);
			let flipped = if state == 0 { mps ^ 1 } else { mps };
			assert_eq!(next[mps ^ 1], tables::TRANS_LPS[state] << 1 | flipped as u8);
		}
	}
	// The LPS range that bounds a context's bin to 6 bits.
	assert_eq!(tables::RANGE_LPS[..63].iter().flatten().min(), Some(&6));
}

/// Random rows of bins, biased or not, with `I_PCM` samples among them, read back as the standard's own decoding
/// process reads them, ending on the stop bit. Each row takes the bits its states count.
#[test]
fn bins_round_trip() {
	for seed in 0..300 {
		let mut rng = Rng::new(seed);
		let (p, qp) = (seed % 2 == 0, rng.below(52) as i32);
		let mut header = BitWriter::default();
		for _ in 0..rng.below(20) {
			header.bit(rng.below(2) == 1);
		}
		let start = header.len().div_ceil(8) * 8;
		let mut w = Writer::new(header, p, qp).unwrap();
		// A few contexts whose bins rarely vary drift to the limits of their states.
		let (contexts, bias) = (1 + rng.below(TERMINATE as u64 - 1), 1 + rng.below(200));
		let mut rows = Vec::new();
		for _ in 0..1 + rng.below(4) {
			let mut row = Bins::default();
			for _ in 0..rng.below(3000) {
				match rng.below(400) {
					0 => {
						row.ops.push(PCM);
						row.pcm.push(std::array::from_fn(|_| rng.next() as u8));
					}
					1..=20 => row.ops.push(MORE),
					21..=30 => row.ops.push(QP | (AFTER_QP * rng.below(2) as Op) | rng.below(52) as Op),
					31..=120 => row.bypass(1 + rng.below(20) as u32, rng.next() as u32),
					_ => row.decision(rng.below(contexts) as usize, rng.below(bias) == 0),
				}
			}
			let (mut states, before) = (w.states(), w.bits());
			let more = usize::from(w.0.started()) * 8;
			w.append(&row.row()).unwrap().unwrap();
			if row.pcm.is_empty() {
				let bits = states.0.count(&row.ops);
				assert!((bits..=bits + more).contains(&(w.bits() - before)), "seed {seed}");
				assert_eq!(states.0.contexts(), w.0.current().contexts());
				assert_eq!(states.0.range(), w.0.current().range());
			}
			rows.push(row);
		}
		let (data, bins) = w.finish().unwrap();

		let mut spec = Spec::new(&data, start, p, qp);
		let mut read = 0;
		let (mut last, mut changed) = (qp, false);
		for (i, row) in rows.iter().enumerate() {
			if i > 0 {
				assert!(!spec.terminate());
				read += 1;
			}
			let mut pcm = row.pcm.iter();
			for &op in &row.ops {
				match op {
					MORE => assert!(!spec.terminate(), "seed {seed}"),
					PCM => {
						assert!(spec.terminate(), "seed {seed}");
						while !spec.at.is_multiple_of(8) {
							assert_eq!(spec.bit(), 0, "pcm_alignment_zero_bit");
						}
						let samples = pcm.next().unwrap();
						assert_eq!(&data[spec.at / 8..][..384], samples);
						spec.at += 8 * 384;
						spec.start();
					}
					QP..BYPASS => {
						// Table 9-3's unary code of mb_qp_delta, by 9.3.3.1.1.5's contexts.
						let mut context = 60 + usize::from(changed && op & AFTER_QP != 0);
						let mut ones = 0;
						while spec.decision(context) {
							ones += 1;
							context = if ones == 1 { 62 } else { 63 };
						}
						let delta = if ones % 2 == 1 { (ones + 1) / 2 } else { -(ones / 2) };
						assert!((-26..=25).contains(&delta), "seed {seed}");
						last = (last + delta + 52) % 52;
						changed = delta != 0;
						assert_eq!(last, i32::from(op & 63), "seed {seed}");
						read += ones as u64;
					}
					BYPASS.. => {
						let count = op >> 8 & 15;
						for i in (0..count).rev() {
							assert_eq!(spec.bypass(), op >> i & 1 != 0, "seed {seed}");
						}
						read += u64::from(count) - 1;
					}
					_ => assert_eq!(spec.decision(usize::from(op >> 1)), op & 1 != 0, "seed {seed}"),
				}
				read += 1;
			}
		}
		assert!(spec.terminate(), "seed {seed}: end_of_slice_flag");
		assert_eq!(read + 1, bins);
		// The last bit read is the stop bit, and zeros fill its byte.
		let stop = 8 * data.len() - 1 - data.last().unwrap().trailing_zeros() as usize;
		assert_eq!(spec.at - 1, stop, "seed {seed}");
	}
}

/// An `I_NxN` macroblock of random levels up to `most`, every block's coded.
fn macroblock(rng: &mut Rng, most: u64) -> Mb {
	let mut mb = Mb::new();
	mb.reset();
	mb.kind = Kind::INxN;
	mb.rem_modes = [-1; 16];
	mb.cbp = 0x2f;
	mb.total = [15; 24];
	let mut level = || (1 + rng.below(most) as i32) * if rng.below(2) == 0 { 1 } else { -1 };
	mb.luma = std::array::from_fn(|_| std::array::from_fn(|_| level()));
	mb.chroma_dc = std::array::from_fn(|_| std::array::from_fn(|_| level()));
	// The last of a chroma AC block's places is past its end.
	mb.chroma_ac =
		std::array::from_fn(|_| std::array::from_fn(|_| std::array::from_fn(|i| if i < 15 { level() } else { 0 })));
	mb
}

/// A macroblock its row judged by contexts that expect it, after a slice whose contexts expect the opposite, takes
/// more bits than it may, which the writer catches. From the writer's own states, the row refuses it.
#[test]
fn overflow_is_caught() {
	let mut caught = 0;
	let mut rng = Rng::new(1);
	for (most, seed) in (2..15).flat_map(|most| (0..8).map(move |seed| (most, seed))) {
		let mb = macroblock(&mut rng, most);
		let mut row = RowBins::default();
		let missing = api::Neighbour::empty(false);
		row.0.layer(false, missing, missing, view(&mb)).unwrap();
		let mut states = States::new(false, 26);
		for _ in 0..20 {
			states.0.count(row.0.ops());
		}
		// Each context's last bin in the macroblock, and enough of its opposite to reach the last state.
		let mut last = [None; TERMINATE];
		for &op in row.0.ops().iter().filter(|&&op| op < MORE) {
			last[usize::from(op >> 1)] = Some(op & 1 != 0);
		}
		let mut before = Bins::default();
		for (i, bin) in last.into_iter().enumerate() {
			for _ in 0..if bin.is_some() { 100 } else { 0 } {
				before.decision(i, bin == Some(false));
			}
		}
		let slice = || {
			let mut w = Writer::new(BitWriter::default(), false, 26).unwrap();
			w.append(&before.row()).unwrap().unwrap();
			w
		};

		row.clear(states);
		let mut w = slice();
		let overflowed = row.push(false, [None; 2], &mb).is_ok() && w.append(&row).unwrap().is_err();
		caught += usize::from(overflowed);

		let mut w = slice();
		row.clear(w.states());
		let fits = row.push(false, [None; 2], &mb).is_ok();
		assert!(!(overflowed && fits), "levels up to {most}, seed {seed}");
		if fits {
			w.append(&row).unwrap().unwrap();
		} else {
			assert!(row.0.ops().is_empty(), "a refused macroblock adds nothing");
		}
	}
	assert!(caught > 0, "no macroblock overflowed");
}

/// `cabac_zero_word`s are the fewest that keep a picture's bins within 7.4.2.10's bound on its bytes.
#[test]
fn zero_words_hold_the_bound() {
	let mut rng = Rng::new(5);
	let holds = |bins: u64, mbs: u64, bytes: u64| 3 * bins <= 32 * bytes + 288 * mbs;
	let mut added = 0;
	for _ in 0..10_000 {
		let (mbs, bytes) = (1 + rng.below(8160), 5 + rng.below(100_000));
		let bins = rng.below(32 * bytes + 200 * mbs);
		let words = zero_words(bins, mbs, bytes);
		assert!(holds(bins, mbs, bytes + 3 * words));
		if words > 0 {
			added += 1;
			assert!(!holds(bins, mbs, bytes + 3 * (words - 1)));
		}
	}
	assert!(added > 1000);
}

#[test]
fn every_context_at_every_qp() {
	for p in [false, true] {
		for qp in 0..=51 {
			let states = States::new(p, qp);
			let spec = Spec::new(&[0, 0], 0, p, qp);
			for (i, (state, mps)) in spec.contexts.into_iter().enumerate() {
				assert_eq!(states.0.contexts()[i], (state as u8) << 1 | u8::from(mps));
			}
		}
	}
}

#[test]
fn rejected_layer_keeps_previous_macroblock() {
	let mut row = RowBins::default();
	row.clear(States::new(true, 26));
	let mut mb = Mb::new();
	mb.kind = Kind::Skip;
	row.push(true, [None; 2], &mb).unwrap();
	let kept = row.0.ops().to_vec();
	mb.kind = Kind::Inter8x8 { ref0: false };
	mb.sub[3] = 1;
	assert_eq!(row.push(true, [None; 2], &mb), Err(Error::Unsupported));
	assert_eq!(row.0.ops(), kept);
	mb.sub[3] = 0;
	mb.cbp = 1;
	mb.luma[0][0] = 32768;
	assert_eq!(row.push(true, [None; 2], &mb), Err(Error::Range));
	assert_eq!(row.0.ops(), kept);
}

/// Price the bins emitted by the production writer, including the terminal bin
/// on the last reference. Vary both neighbours independently at every list size.
#[test]
fn reference_costs_follow_writer() {
	use crate::encode::bits::{Bits, SCALE, ue};

	let mut mb = Mb::new();
	mb.reset();
	mb.kind = Kind::Inter16x16;
	mb.cbp = 0;
	let neighbours = [0, 1].map(|index| {
		mb.ref_idx[0][0] = index;
		Neighbour::new(&mb)
	});
	for refs in 1..=16 {
		let states = States::new(true, 26);
		let bits = Bits::cabac(true, false, refs, &states);
		let cavlc = Bits::cavlc(refs);
		for index in 0..refs {
			mb.ref_idx[0][0] = index;
			let expected = match refs {
				1 => 0,
				2 => SCALE,
				_ => SCALE * ue(u32::from(index)),
			};
			assert_eq!(cavlc.reference[usize::from(index)], [expected; 4]);
			for inc in 0..4 {
				let mut row = RowBins::default();
				row.clear(states.clone());
				let near = [inc & 1, inc >> 1].map(|n| Some(&neighbours[n]));
				row.push_with(
					true,
					near,
					Slice {
						refs,
						qp: 26,
						high: false,
					},
					&mb,
				)
				.unwrap();
				let bins = row.0.ops().iter().filter(|&&op| (54..=59).contains(&(op >> 1)));
				let cost: f64 = bins.map(|&op| states.entropy(usize::from(op >> 1), op & 1 != 0)).sum();
				assert_eq!(
					bits.reference[usize::from(index)][inc],
					(cost * f64::from(SCALE)).round() as u32
				);
			}
		}
	}
}
