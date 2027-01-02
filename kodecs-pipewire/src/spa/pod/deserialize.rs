use super::{
	CanonicalFixedSizedPod as Fixed, ChoiceValue, Object, Property, PropertyFlags, Value, ValueArray,
	frame::{BIG, Codec, invalid, oom},
};
use crate::{
	api::{self, Decoded, Leaf, Selection},
	spa::{
		sys,
		utils::{Choice, ChoiceEnum, ChoiceFlags, Fd, Fraction, Id, Rectangle},
	},
};
use std::io::Result;

/// Reads a streaming POD frame and returns the unused bytes.
pub struct PodDeserializer;
impl PodDeserializer {
	/// Decode the first padded frame, returning the remaining bytes and the owned value.
	/// Returns `InvalidData` for truncated or unsupported frames and malformed value bodies.
	pub fn deserialize_any_from(input: &[u8]) -> Result<(&[u8], Value)> {
		let (value, rest) = api::decode(input, BIG).ok_or_else(invalid)?;
		let value = match value {
			Decoded::Value(v) => leaf(v)?,
			Decoded::Object(type_, id, mut body) => {
				let mut properties = Vec::new();
				while !body.is_empty() {
					let (key, flags, v, tail) = api::decode_property(body, BIG).ok_or_else(invalid)?;
					properties.try_reserve(1).map_err(oom)?;
					properties.push(Property {
						key,
						flags: PropertyFlags::from_bits_retain(flags),
						value: leaf(v)?,
					});
					body = tail;
				}
				Value::Object(Object { type_, id, properties })
			}
		};
		Ok((rest, value))
	}
}

fn elements<T: Fixed + Codec>(data: &[u8]) -> Result<Vec<T>> {
	let mut values = Vec::new();
	let chunks = data.chunks(T::SIZE);
	values.try_reserve_exact(chunks.len()).map_err(oom)?;
	for item in chunks {
		values.push(T::decode(item)?);
	}
	Ok(values)
}

fn choice<T: Fixed + Codec>(flags: u32, selection: Selection<'_>) -> Result<Choice<T>> {
	let c = match selection {
		Selection::Fixed(default) => ChoiceEnum::None(T::decode(default)?),
		Selection::Range(default, min, max) => ChoiceEnum::Range {
			default: T::decode(default)?,
			min: T::decode(min)?,
			max: T::decode(max)?,
		},
		Selection::Step(default, min, max, step) => ChoiceEnum::Step {
			default: T::decode(default)?,
			min: T::decode(min)?,
			max: T::decode(max)?,
			step: T::decode(step)?,
		},
		Selection::Enum(default, rest) => ChoiceEnum::Enum {
			default: T::decode(default)?,
			alternatives: elements(rest)?,
		},
		Selection::Flags(default, rest) => ChoiceEnum::Flags {
			default: T::decode(default)?,
			flags: elements(rest)?,
		},
	};
	Ok(Choice(ChoiceFlags::from_bits_retain(flags), c))
}

pub(super) fn leaf(value: Leaf<'_>) -> Result<Value> {
	macro_rules! typed {
		($value:expr, $(($tag:ident, $ty:ty, $variant:ident)),+) => {
			match $value {
				Leaf::Empty => Value::None,
				Leaf::Text(text) => {
					let mut s = String::new();
					s.try_reserve_exact(text.len()).map_err(oom)?;
					s.push_str(text);
					Value::String(s)
				}
				Leaf::Bytes(bytes) => {
					let mut v = Vec::new();
					v.try_reserve_exact(bytes.len()).map_err(oom)?;
					v.extend_from_slice(bytes);
					Value::Bytes(v)
				}
				$(
					Leaf::Scalar(sys::$tag, b) => Value::$variant(<$ty>::decode(b)?),
					Leaf::Array(sys::$tag, b) => Value::ValueArray(ValueArray::$variant(elements(b)?)),
					Leaf::Choice(sys::$tag, f, selection) => Value::Choice(ChoiceValue::$variant(choice(f, selection)?)),
				)+
				_ => return Err(invalid()),
			}
		};
	}
	Ok(typed!(
		value,
		(SPA_TYPE_Bool, bool, Bool),
		(SPA_TYPE_Int, i32, Int),
		(SPA_TYPE_Long, i64, Long),
		(SPA_TYPE_Id, Id, Id),
		(SPA_TYPE_Fraction, Fraction, Fraction),
		(SPA_TYPE_Rectangle, Rectangle, Rectangle),
		(SPA_TYPE_Float, f32, Float),
		(SPA_TYPE_Double, f64, Double),
		(SPA_TYPE_Fd, Fd, Fd)
	))
}
