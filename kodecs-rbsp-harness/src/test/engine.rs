use super::{Random, rounds};
use crate::{Context, Engine, Terminated};

/// The numbers of a table in the specification that the engine is proven against.
fn table(name: &str) -> Vec<u64> {
	let spec = include_str!("../../../rattle/rbsp/specs/Cabac.antt");
	let (_, rest) = spec.split_once(&format!("\n{name} = [")).unwrap();
	let (table, _) = rest.split_once("\n\n").unwrap();
	table
		.split(|it: char| !it.is_ascii_digit())
		.filter(|it| !it.is_empty())
		.map(|it| it.parse().unwrap())
		.collect()
}

struct Tables {
	range_lps: Vec<u64>,
	after_lps: Vec<u64>,
	after_mps: Vec<u64>,
}

/// H.264 9.3.1.2 and 9.3.3.2, a bit at a time.
#[derive(Clone)]
struct Model<'a> {
	data: &'a [u8],
	consumed: u64,
	offset: u64,
	range: u64,
}

impl<'a> Model<'a> {
	fn start(data: &'a [u8], at: usize) -> Option<Self> {
		let mut it = Self {
			data,
			consumed: 8 * at as u64,
			offset: 0,
			range: 510,
		};
		for _ in 0..9 {
			it.shift();
		}
		(it.offset < 510).then_some(it)
	}

	/// Takes the next bit, or a zero past the end.
	fn shift(&mut self) {
		let byte = self.data.get((self.consumed / 8) as usize).copied().unwrap_or(0);
		self.offset = self.offset << 1 | u64::from(byte >> (7 - self.consumed % 8) & 1);
		self.consumed += 1;
	}

	fn renormalize(&mut self) {
		while self.range < 256 {
			self.range <<= 1;
			self.shift();
		}
	}

	fn decision(&mut self, tables: &Tables, ctx: &mut u8) -> bool {
		let state = usize::from(*ctx >> 1);
		let mut mps = *ctx & 1;
		let lps = tables.range_lps[4 * state + (self.range >> 6 & 3) as usize];
		self.range -= lps;
		let mut bin = mps;
		let next = if self.offset >= self.range {
			bin = 1 - mps;
			self.offset -= self.range;
			self.range = lps;
			if state == 0 {
				mps = 1 - mps;
			}
			tables.after_lps[state]
		} else {
			tables.after_mps[state]
		};
		*ctx = (next as u8) << 1 | mps;
		self.renormalize();
		bin == 1
	}

	fn bypass(&mut self) -> bool {
		self.shift();
		let bin = self.offset >= self.range;
		if bin {
			self.offset -= self.range;
		}
		bin
	}

	/// How many bits were read, if the bin is 1.
	fn terminate(&mut self) -> Option<u64> {
		self.range -= 2;
		if self.offset >= self.range {
			return Some(self.consumed);
		}
		self.renormalize();
		None
	}

	fn exp_golomb(&mut self, mut k: u32) -> Option<u32> {
		if k > 16 {
			return None;
		}
		let mut value = 0;
		while self.bypass() {
			value += 1 << k;
			k += 1;
			if k > 16 {
				return None;
			}
		}
		for i in (0..k).rev() {
			value += u32::from(self.bypass()) << i;
		}
		Some(value)
	}
}

#[test]
fn matches_the_equations() {
	let tables = Tables {
		range_lps: table("range_lps"),
		after_lps: table("after_lps"),
		after_mps: table("after_mps"),
	};
	assert_eq!(tables.range_lps.len(), 4 * 64);
	assert_eq!([tables.after_lps.len(), tables.after_mps.len()], [64; 2]);

	let mut random = Random(9);
	let (mut ended, mut refused) = (0, 0);
	for _ in 0..rounds(4_000) {
		let data: Box<[u8]> = (0..random.below(60)).map(|_| random.next() as u8).collect();
		let at = random.below(data.len() as u64 + 3) as usize;
		let mut engine = Engine::start(&data, at);
		let Some(mut model) = Model::start(&data, at) else {
			assert!(engine.is_none());
			refused += 1;
			continue;
		};
		let mut contexts: [u8; 8] = std::array::from_fn(|_| random.below(128) as u8);
		let mut words = contexts.map(Context::new);
		// Past the data's end too, where zeros follow.
		for _ in 0..random.below(400) {
			let mut it = engine.take().unwrap();
			assert_eq!(
				(it.consumed(), it.offset(), it.range()),
				(model.consumed, model.offset, model.range)
			);
			match random.below(16) {
				0 => match it.terminate() {
					Terminated::Next(next) => {
						assert_eq!(model.terminate(), None);
						it = next;
					}
					Terminated::End(consumed) => {
						assert_eq!(model.terminate(), Some(consumed));
						ended += 1;
						break;
					}
				},
				1 => {
					let k = random.below(18) as u32;
					assert_eq!(it.exp_golomb(k), model.exp_golomb(k));
				}
				2 => it = Engine::resume(&data, model.consumed, model.offset, model.range).unwrap(),
				3..8 => assert_eq!(it.bypass(), model.bypass()),
				_ => {
					let i = random.below(8) as usize;
					assert_eq!(it.decision(&mut words[i]), model.decision(&tables, &mut contexts[i]));
					assert_eq!(words[i].state(), contexts[i]);
				}
			}
			engine = Some(it);
		}
	}
	if !cfg!(miri) {
		assert!(ended > 0 && refused > 0);
	}
}

#[test]
fn refuses_registers_that_no_engine_has() {
	assert!(Engine::start(&[0xff, 0x00], 0).is_none());
	assert!(Engine::start(&[0xfe, 0x80], 0).is_some());
	for (offset, range, valid) in [
		(0, 255, false),
		(0, 256, true),
		(255, 256, true),
		(256, 256, false),
		(510, 511, true),
		(0, 512, false),
	] {
		assert_eq!(
			Engine::resume(&[], 9, offset, range).is_some(),
			valid,
			"{offset} {range}"
		);
	}
}
