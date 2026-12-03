//! Sound card enumeration
use super::error::*;
use libc::{c_char, c_int};

use core::ffi::CStr;
use std::string::String;

/// An ALSA sound card, uniquely identified by its index.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Card(c_int);

/// Iterate over existing sound cards.
#[derive(Debug)]
pub struct Iter(Option<c_int>);

impl Iter {
	pub fn new() -> Iter {
		Iter(Some(-1))
	}
}

impl Iterator for Iter {
	type Item = Result<Card>;

	fn next(&mut self) -> Option<Result<Card>> {
		let mut index = self.0.take()?;
		match acheck!(snd_card_next(&mut index)) {
			Ok(_) if index == -1 => None,
			Ok(_) => {
				self.0 = Some(index);
				Some(Ok(Card(index)))
			}
			Err(e) => Some(Err(e)),
		}
	}
}

impl Card {
	pub fn new(index: c_int) -> Card {
		Card(index)
	}
	pub fn from_name(s: &CStr) -> Result<Card> {
		acheck!(snd_card_get_index(s.as_ptr())).map(Card)
	}
	pub fn get_name(&self) -> Result<String> {
		let mut c: *mut c_char = ::core::ptr::null_mut();
		acheck!(snd_card_get_name(self.0, &mut c)).and_then(|_| from_alloc("snd_card_get_name", c))
	}
	pub fn get_longname(&self) -> Result<String> {
		let mut c: *mut c_char = ::core::ptr::null_mut();
		acheck!(snd_card_get_longname(self.0, &mut c)).and_then(|_| from_alloc("snd_card_get_longname", c))
	}

	pub fn get_index(&self) -> c_int {
		self.0
	}
}

impl Default for Iter {
	fn default() -> Self {
		Self::new()
	}
}
