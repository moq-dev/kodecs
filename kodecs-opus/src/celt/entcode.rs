#![forbid(unsafe_code)]

use crate::silk::macros::EC_CLZ0;

use super::entdec::ec_dec;
use super::entenc::ec_enc;

pub const EC_SYM_BITS: i32 = 8;
pub const EC_CODE_BITS: i32 = 32;
pub const EC_SYM_MAX: u32 = (1_u32 << EC_SYM_BITS).wrapping_sub(1);
pub const EC_CODE_SHIFT: i32 = EC_CODE_BITS - EC_SYM_BITS - 1;
pub const EC_CODE_TOP: u32 = 1_u32 << (EC_CODE_BITS - 1);
pub const EC_CODE_BOT: u32 = EC_CODE_TOP >> EC_SYM_BITS;
pub const EC_CODE_EXTRA: i32 = (EC_CODE_BITS - 2) % EC_SYM_BITS + 1;

pub type ec_window = u32;

pub struct ec_ctx<B> {
	pub buf: B,
	pub storage: u32,
	pub end_offs: u32,
	pub end_window: ec_window,
	pub nend_bits: i32,
	pub nbits_total: i32,
	pub offs: u32,
	pub rng: u32,
	pub val: u32,
	pub ext: u32,
	pub rem: i32,
	pub error: i32,
}

/// Selects the direction of operations shared by the CELT encoder and decoder.
pub trait ec_buffer<'a>: Sized {
	const ENCODE: bool;

	fn encoder<'s>(ctx: &'s mut ec_ctx<Self>) -> &'s mut ec_enc<'a>;
	fn decoder<'s>(ctx: &'s mut ec_ctx<Self>) -> &'s mut ec_dec<'a>;
}

impl<'a> ec_buffer<'a> for &'a mut [u8] {
	const ENCODE: bool = true;

	fn encoder<'s>(ctx: &'s mut ec_enc<'a>) -> &'s mut ec_enc<'a> {
		ctx
	}

	fn decoder<'s>(_: &'s mut ec_enc<'a>) -> &'s mut ec_dec<'a> {
		unreachable!("use the range encoder when encoding")
	}
}

impl<'a> ec_buffer<'a> for &'a [u8] {
	const ENCODE: bool = false;

	fn encoder<'s>(_: &'s mut ec_dec<'a>) -> &'s mut ec_enc<'a> {
		unreachable!("use the range decoder when decoding")
	}

	fn decoder<'s>(ctx: &'s mut ec_dec<'a>) -> &'s mut ec_dec<'a> {
		ctx
	}
}

#[derive(Default, Copy, Clone)]
pub struct ec_ctx_saved {
	pub storage: u32,
	pub end_offs: u32,
	pub end_window: ec_window,
	pub nend_bits: i32,
	pub nbits_total: i32,
	pub offs: u32,
	pub rng: u32,
	pub val: u32,
	pub ext: u32,
	pub rem: i32,
	pub error: i32,
}

impl<B> ec_ctx<B> {
	pub fn save(&self) -> ec_ctx_saved {
		ec_ctx_saved {
			storage: self.storage,
			end_offs: self.end_offs,
			end_window: self.end_window,
			nend_bits: self.nend_bits,
			nbits_total: self.nbits_total,
			offs: self.offs,
			rng: self.rng,
			val: self.val,
			ext: self.ext,
			rem: self.rem,
			error: self.error,
		}
	}

	/// NOTE: this function will summon dragons if you pass a `saved` value from a different `ec_ctx`.
	///
	/// Also, you obviously don't want to pass a default `ec_ctx_saved` value.
	pub fn restore(&mut self, saved: ec_ctx_saved) {
		self.storage = saved.storage;
		self.end_offs = saved.end_offs;
		self.end_window = saved.end_window;
		self.nend_bits = saved.nend_bits;
		self.nbits_total = saved.nbits_total;
		self.offs = saved.offs;
		self.rng = saved.rng;
		self.val = saved.val;
		self.ext = saved.ext;
		self.rem = saved.rem;
		self.error = saved.error;
	}
}

pub const EC_UINT_BITS: i32 = 8;
pub const EC_WINDOW_SIZE: i32 = ::core::mem::size_of::<ec_window>() as i32 * 8;
pub const BITRES: i32 = 3;

#[inline]
pub fn ec_get_error<B>(this: &ec_ctx<B>) -> i32 {
	this.error
}

#[inline]
pub fn ec_tell<B>(this: &ec_ctx<B>) -> i32 {
	this.nbits_total - (EC_CLZ0 - this.rng.leading_zeros() as i32)
}

#[inline]
pub fn celt_udiv(n: u32, d: u32) -> u32 {
	n.wrapping_div(d)
}

#[inline]
pub fn celt_sudiv(n: i32, d: i32) -> i32 {
	n / d
}

pub fn ec_tell_frac<B>(this: &ec_ctx<B>) -> u32 {
	static correction: [u32; 8] = [35733, 38967, 42495, 46340, 50535, 55109, 60097, 65535];
	let mut nbits: u32 = 0;
	let mut r: u32 = 0;
	let mut l: i32 = 0;
	let mut b: u32 = 0;
	nbits = (this.nbits_total << BITRES) as u32;
	l = EC_CLZ0 - (this.rng).leading_zeros() as i32;
	r = this.rng >> (l - 16);
	b = (r >> 12).wrapping_sub(8);
	b = b.wrapping_add((r > correction[b as usize]) as i32 as u32);
	l = ((l << 3) as u32).wrapping_add(b) as i32;
	nbits.wrapping_sub(l as u32)
}
