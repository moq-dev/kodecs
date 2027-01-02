use super::{
	CanonicalFixedSizedPod as Fixed, ChoiceValue, Value, ValueArray,
	frame::{Codec, Word, invalid, oom},
};
use crate::{
	api::{self, Header, Shape},
	spa::{
		sys,
		utils::{Choice, ChoiceEnum},
	},
};
use std::io::{Result, Write};

/// Grow the final aligned buffer, zeroing padding and string terminators.
fn append(words: &mut Vec<Word>, count: usize) -> Result<&mut [u8]> {
	let start = words.len();
	let end = start.checked_add(count).ok_or_else(invalid)?;
	words.try_reserve(count).map_err(oom)?;
	words.resize(end, Word([0; 8]));
	Ok(bytes_mut(words.get_mut(start..).ok_or_else(invalid)?))
}

fn bytes_mut(added: &mut [Word]) -> &mut [u8] {
	// SAFETY: Word is exactly eight initialized bytes with no padding. The
	// exclusive borrow ends before the next append can move the allocation.
	unsafe { std::slice::from_raw_parts_mut(added.as_mut_ptr().cast(), size_of_val(added)) }
}

fn prefix(mut out: &mut [u8], header: Header) -> Result<&mut [u8]> {
	for word in header.words.get(..header.used).ok_or_else(invalid)? {
		out.write_all(&word.to_ne_bytes())?;
	}
	Ok(out)
}

/// An optional property prefix is reserved and written together with its value's header.
type Destination<'a> = (&'a mut Vec<Word>, Option<(u32, u32)>);

fn begin<'a>((out, property): Destination<'a>, shape: Shape<'_>) -> Result<&'a mut [u8]> {
	let header = api::header(shape, property).ok_or_else(invalid)?;
	prefix(append(out, header.size / 8)?, header)
}

fn scalar<T: Fixed + Codec>(out: Destination<'_>, value: T) -> Result<()> {
	value.encode(&mut begin(out, Shape::Scalar(T::TYPE))?)
}

fn array<T: Fixed + Codec>(out: Destination<'_>, values: &[T]) -> Result<()> {
	let mut data = begin(out, Shape::Array(T::TYPE, values.len()))?;
	for value in values {
		value.encode(&mut data)?;
	}
	Ok(())
}

fn choice<T: Fixed + Codec>(out: Destination<'_>, choice: &Choice<T>) -> Result<()> {
	use ChoiceEnum::*;
	let (kind, default, rest): (_, _, &[T]) = match &choice.1 {
		None(v) => (sys::SPA_CHOICE_None, v, &[]),
		Range { default, min, max } => (sys::SPA_CHOICE_Range, default, &[*min, *max]),
		Step {
			default,
			min,
			max,
			step,
		} => (sys::SPA_CHOICE_Step, default, &[*min, *max, *step]),
		Enum { default, alternatives } => (sys::SPA_CHOICE_Enum, default, alternatives),
		Flags { default, flags } => (sys::SPA_CHOICE_Flags, default, flags),
	};
	let count = rest.len().checked_add(1).ok_or_else(invalid)?;
	let mut data = begin(out, Shape::Choice(T::TYPE, kind, choice.0.bits(), count))?;
	default.encode(&mut data)?;
	for value in rest {
		value.encode(&mut data)?;
	}
	Ok(())
}

// All three public enums have the same fixed-width variants.
macro_rules! fixed {
	($ty:ident, $v:expr, $func:ident, $out:expr, $($name:ident),+) => {
		match $v { $($ty::$name(v) => $func($out, v),)+ }
	};
}

fn leaf(out: Destination<'_>, value: &Value) -> Result<()> {
	match value {
		Value::None => {
			begin(out, Shape::Empty)?;
			Ok(())
		}
		Value::String(s) => begin(out, Shape::Text(s))?.write_all(s.as_bytes()),
		Value::Bytes(b) => begin(out, Shape::Bytes(b.len()))?.write_all(b),
		Value::Object(_) => Err(invalid()),
		Value::Bool(v) => scalar(out, *v),
		Value::Int(v) => scalar(out, *v),
		Value::Long(v) => scalar(out, *v),
		Value::Id(v) => scalar(out, *v),
		Value::Fraction(v) => scalar(out, *v),
		Value::Rectangle(v) => scalar(out, *v),
		Value::Float(v) => scalar(out, *v),
		Value::Double(v) => scalar(out, *v),
		Value::Fd(v) => scalar(out, *v),
		Value::ValueArray(v) => fixed!(
			ValueArray, v, array, out, Bool, Int, Long, Id, Fraction, Rectangle, Float, Double, Fd
		),
		Value::Choice(v) => fixed!(
			ChoiceValue,
			v,
			choice,
			out,
			Bool,
			Int,
			Long,
			Id,
			Fraction,
			Rectangle,
			Float,
			Double,
			Fd
		),
	}
}

pub(super) fn frame(value: &Value) -> Result<Vec<Word>> {
	let mut out = Vec::new();
	if let Value::Object(o) = value {
		append(&mut out, 2)?;
		for p in &o.properties {
			leaf((&mut out, Some((p.key, p.flags.bits()))), &p.value)?;
		}
		let body = out.get(2..).ok_or_else(invalid)?;
		let header = api::header(Shape::Object(o.type_, o.id, size_of_val(body)), None).ok_or_else(invalid)?;
		prefix(bytes_mut(&mut out), header)?;
	} else {
		leaf((&mut out, None), value)?;
	}
	Ok(out)
}
