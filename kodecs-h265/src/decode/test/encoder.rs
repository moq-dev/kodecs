//! The arithmetic encoder (9.3.5), for tests to write slice data of which they know the values.

/// `rangeTabLps` (table 9-52).
#[rustfmt::skip]
const RANGE_LPS: [[u32; 4]; 64] = [
	[128, 176, 208, 240], [128, 167, 197, 227], [128, 158, 187, 216], [123, 150, 178, 205],
	[116, 142, 169, 195], [111, 135, 160, 185], [105, 128, 152, 175], [100, 122, 144, 166],
	[95, 116, 137, 158], [90, 110, 130, 150], [85, 104, 123, 142], [81, 99, 117, 135],
	[77, 94, 111, 128], [73, 89, 105, 122], [69, 85, 100, 116], [66, 80, 95, 110],
	[62, 76, 90, 104], [59, 72, 86, 99], [56, 69, 81, 94], [53, 65, 77, 89],
	[51, 62, 73, 85], [48, 59, 69, 80], [46, 56, 66, 76], [43, 53, 63, 72],
	[41, 50, 59, 69], [39, 48, 56, 65], [37, 45, 54, 62], [35, 43, 51, 59],
	[33, 41, 48, 56], [32, 39, 46, 53], [30, 37, 43, 50], [29, 35, 41, 48],
	[27, 33, 39, 45], [26, 31, 37, 43], [24, 30, 35, 41], [23, 28, 33, 39],
	[22, 27, 32, 37], [21, 26, 30, 35], [20, 24, 29, 33], [19, 23, 27, 31],
	[18, 22, 26, 30], [17, 21, 25, 28], [16, 20, 23, 27], [15, 19, 22, 25],
	[14, 18, 21, 24], [14, 17, 20, 23], [13, 16, 19, 22], [12, 15, 18, 21],
	[12, 14, 17, 20], [11, 14, 16, 19], [11, 13, 15, 18], [10, 12, 15, 17],
	[10, 12, 14, 16], [9, 11, 13, 15], [9, 11, 12, 14], [8, 10, 12, 14],
	[8, 9, 11, 13], [7, 9, 11, 12], [7, 9, 10, 12], [7, 8, 10, 11],
	[6, 8, 9, 11], [6, 7, 9, 10], [6, 7, 8, 9], [2, 2, 2, 2],
];

/// `transIdxLps` (table 9-53).
#[rustfmt::skip]
const AFTER_LPS: [u8; 64] = [
	0, 0, 1, 2, 2, 4, 4, 5, 6, 7, 8, 9, 9, 11, 11, 12,
	13, 13, 15, 15, 16, 16, 18, 18, 19, 19, 21, 21, 22, 22, 23, 24,
	24, 25, 26, 26, 27, 27, 28, 29, 29, 30, 30, 30, 31, 32, 32, 33,
	33, 33, 34, 34, 35, 35, 35, 36, 36, 36, 37, 37, 37, 38, 38, 63,
];

/// A context variable.
#[derive(Clone, Copy)]
pub(super) struct Context {
	state: u8,
	mps: bool,
}

impl Context {
	/// 9.3.2.2.
	pub(super) fn new(value: i32, qp: i32) -> Self {
		let state = (((((value >> 4) * 5 - 45) * qp) >> 4) + ((value & 15) << 3) - 16).clamp(1, 126);
		Self {
			state: if state <= 63 { 63 - state } else { state - 64 } as u8,
			mps: state > 63,
		}
	}
}

pub(super) struct Encoder {
	low: u32,
	range: u32,
	outstanding: usize,
	/// Whether no bit came yet. The first says nothing.
	first: bool,
	bits: Vec<bool>,
}

impl Encoder {
	pub(super) fn new() -> Self {
		Self {
			low: 0,
			range: 510,
			outstanding: 0,
			first: true,
			bits: Vec::new(),
		}
	}

	fn put(&mut self, bit: bool) {
		if !std::mem::take(&mut self.first) {
			self.bits.push(bit);
		}
		let outstanding = std::mem::take(&mut self.outstanding);
		self.bits.extend(std::iter::repeat_n(!bit, outstanding));
	}

	fn renormalize(&mut self) {
		while self.range < 256 {
			if self.low < 256 {
				self.put(false);
			} else if self.low >= 512 {
				self.low -= 512;
				self.put(true);
			} else {
				self.low -= 256;
				self.outstanding += 1;
			}
			self.range <<= 1;
			self.low <<= 1;
		}
	}

	pub(super) fn bin(&mut self, context: &mut Context, bin: bool) {
		let least = RANGE_LPS[usize::from(context.state)][(self.range >> 6 & 3) as usize];
		self.range -= least;
		if bin == context.mps {
			context.state = (context.state + 1).min(62);
		} else {
			self.low += self.range;
			self.range = least;
			context.mps ^= context.state == 0;
			context.state = AFTER_LPS[usize::from(context.state)];
		}
		self.renormalize();
	}

	pub(super) fn bypass(&mut self, bin: bool) {
		self.low <<= 1;
		if bin {
			self.low += self.range;
		}
		if self.low >= 1024 {
			self.low -= 1024;
			self.put(true);
		} else if self.low < 512 {
			self.put(false);
		} else {
			self.low -= 512;
			self.outstanding += 1;
		}
	}

	pub(super) fn fixed(&mut self, value: u32, bits: u32) {
		for bit in (0..bits).rev() {
			self.bypass(value >> bit & 1 != 0);
		}
	}

	/// Truncated rice without a suffix.
	pub(super) fn unary(&mut self, value: u32, most: u32) {
		for _ in 0..value {
			self.bypass(true);
		}
		if value < most {
			self.bypass(false);
		}
	}

	/// `EGk` (9.3.3.6).
	pub(super) fn exp_golomb(&mut self, mut value: u32, mut k: u32) {
		while value >= 1 << k {
			self.bypass(true);
			value -= 1 << k;
			k += 1;
		}
		self.bypass(false);
		self.fixed(value, k);
	}

	pub(super) fn terminate(&mut self, bin: bool) {
		self.range -= 2;
		if bin {
			self.low += self.range;
			self.range = 2;
			self.renormalize();
			self.put(self.low >> 9 & 1 != 0);
			// The last one is the stop bit of the slice data.
			self.bits.extend([self.low >> 8 & 1 != 0, true]);
		} else {
			self.renormalize();
		}
	}

	/// The bytes, after a bin that terminates.
	pub(super) fn finish(self) -> Vec<u8> {
		self.bits
			.chunks(8)
			.map(|bits| {
				bits.iter()
					.enumerate()
					.fold(0, |byte, (at, &bit)| byte | u8::from(bit) << (7 - at))
			})
			.collect()
	}
}
