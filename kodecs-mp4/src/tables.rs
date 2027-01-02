#![forbid(unsafe_code)]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects
	)
)]
use crate::{Error, Result, api, boxes::id};
use std::num::NonZeroU32;

// One validated representation for the nine table layouts. No row is read at
// construction time, even when count is u32::MAX and the stride is zero.
#[derive(Debug, Clone, Copy)]
pub(crate) struct View<'a, const KIND: u32>(api::Table<'a>);

impl<'a, const KIND: u32> View<'a, KIND> {
	pub(crate) fn new(data: &'a [u8]) -> Result<Self> {
		Ok(Self(api::table(KIND, data).map_err(Error::fault)?))
	}
}

macro_rules! fields {
	($name:ident, $kind:literal) => {
		pub(crate) type $name<'a> = View<'a, { id($kind) }>;
		impl<'a> $name<'a> {
			pub(crate) fn iter(self) -> impl Iterator<Item = Result<api::Fields>> + 'a {
				(0..self.0.count).map(move |i| api::fields(self.0, i).map_err(Error::fault))
			}
		}
	};
}
fields!(SttsView, b"stts");
fields!(CttsView, b"ctts");
fields!(StscView, b"stsc");
fields!(StszView, b"stsz");
fields!(StssView, b"stss");
fields!(StcoView, b"stco");
fields!(Co64View, b"co64");

impl StszView<'_> {
	pub(crate) fn constant(self) -> Option<NonZeroU32> {
		NonZeroU32::new(self.0.constant)
	}
}

pub(crate) type ElstView<'a> = View<'a, { id(b"elst") }>;
impl<'a> ElstView<'a> {
	pub(crate) fn iter(self) -> impl Iterator<Item = Result<(u64, i64, i16, i16)>> + 'a {
		(0..self.0.count).map(move |i| api::edit(self.0, i).map_err(Error::fault))
	}
}

pub(crate) type TrunView<'a> = View<'a, { id(b"trun") }>;
impl<'a> TrunView<'a> {
	pub(crate) fn iter(self) -> impl Iterator<Item = Result<api::RunSample>> + 'a {
		(0..self.0.count).map(move |i| api::sample(self.0, i).map_err(Error::fault))
	}
	#[cfg(test)]
	pub(crate) fn count(self) -> u32 {
		self.0.count
	}
	pub(crate) fn data_offset(self) -> Option<i32> {
		self.0.data_offset
	}
}
