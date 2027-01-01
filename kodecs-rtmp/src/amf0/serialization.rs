//! Serializes values into bytes per the
//! [AMF0 specification](https://web.archive.org/web/20191226200437/https://www.adobe.com/content/dam/acom/en/devnet/pdf/amf0-file-format-specification.pdf).

use super::Amf0Value;
use super::errors::Amf0SerializationError;
use crate::api::{self, Item, Writer};
use std::collections::HashMap;

/// Serializes values into an amf0 encoded vector of bytes
#[expect(
	clippy::ptr_arg,
	reason = "a slice would break callers that pass this function or convert to its argument"
)]
pub fn serialize(values: &Vec<Amf0Value>) -> Result<Vec<u8>, Amf0SerializationError> {
	finish(Writer::new(), values.iter().map(|value| ("", value)))
}

/// Write defaults once, followed by the application's properties in map order. A configured
/// key overrides its default, even when the value is null.
pub(crate) fn connect_object<const N: usize>(
	writer: Result<Writer, api::EncodeError>,
	defaults: [(&str, Option<Item<'_>>); N],
	properties: &HashMap<String, Amf0Value>,
) -> Result<Vec<u8>, Amf0SerializationError> {
	let mut writer = writer.map_err(Amf0SerializationError::encode)?;
	let defaults =
		defaults.map(|(name, item)| item.filter(|_| !properties.contains_key(name)).map(|item| (name, item)));
	let count = properties.len() + defaults.iter().flatten().count();
	writer
		.put("", Item::Object(count))
		.map_err(Amf0SerializationError::encode)?;
	for (name, item) in defaults.into_iter().flatten() {
		writer.put(name, item).map_err(Amf0SerializationError::encode)?;
	}
	finish(writer, properties.iter().map(|(name, value)| (name.as_str(), value)))
}

fn finish<'a>(
	mut writer: Writer,
	values: impl ExactSizeIterator<Item = (&'a str, &'a Amf0Value)>,
) -> Result<Vec<u8>, Amf0SerializationError> {
	let mut pending = Vec::new();
	push(&mut pending, values)?;
	while let Some((name, value)) = pending.pop() {
		let item = match value {
			Amf0Value::Number(value) => Item::Number(value.to_bits()),
			Amf0Value::Boolean(value) => Item::Boolean(*value),
			Amf0Value::Utf8String(value) => Item::Utf8String(value),
			Amf0Value::Object(properties) => {
				push(
					&mut pending,
					properties.iter().map(|(name, value)| (name.as_str(), value)),
				)?;
				Item::Object(properties.len())
			}
			Amf0Value::StrictArray(values) => {
				push(&mut pending, values.iter().map(|value| ("", value)))?;
				Item::StrictArray(values.len())
			}
			Amf0Value::Null => Item::Null,
			Amf0Value::Undefined => Item::Undefined,
		};
		writer.put(name, item).map_err(Amf0SerializationError::encode)?;
	}
	writer.finish().map_err(Amf0SerializationError::encode)
}

/// Puts `values` before those pending, the first of them last.
fn push<'a>(
	pending: &mut Vec<(&'a str, &'a Amf0Value)>,
	values: impl ExactSizeIterator<Item = (&'a str, &'a Amf0Value)>,
) -> Result<(), Amf0SerializationError> {
	let start = pending.len();
	pending
		.try_reserve(values.len())
		.map_err(|_| Amf0SerializationError::OutOfMemory)?;
	pending.extend(values);
	pending[start..].reverse();
	Ok(())
}

impl Amf0SerializationError {
	pub(crate) fn encode(error: api::EncodeError) -> Self {
		match error {
			api::EncodeError::StringTooLong => Self::NormalStringTooLong,
			api::EncodeError::OutOfMemory => Self::OutOfMemory,
			api::EncodeError::Invalid(_) => Self::InvalidContainer,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::super::Amf0Value;
	use super::super::deserialization::deserialize;
	use super::super::errors::Amf0SerializationError;
	use super::super::markers;
	use super::serialize;
	use std::collections::HashMap;

	#[test]
	fn values_round_trip_through_their_wire_bytes() {
		let number = [&[markers::NUMBER_MARKER][..], &332f64.to_be_bytes()].concat();
		let property = [&[0, 4][..], b"test", &number].concat();
		for (value, bytes) in [
			(Amf0Value::Number(332.0), number.clone()),
			(Amf0Value::Boolean(true), vec![markers::BOOLEAN_MARKER, 1]),
			(Amf0Value::Boolean(false), vec![markers::BOOLEAN_MARKER, 0]),
			(
				Amf0Value::Utf8String("test".into()),
				[&[markers::STRING_MARKER, 0, 4][..], b"test"].concat(),
			),
			(Amf0Value::Null, vec![markers::NULL_MARKER]),
			(Amf0Value::Undefined, vec![markers::UNDEFINED_MARKER]),
			(
				Amf0Value::Object(HashMap::from([("test".into(), Amf0Value::Number(332.0))])),
				[
					&[markers::OBJECT_MARKER][..],
					&property,
					&[0, 0, markers::OBJECT_END_MARKER],
				]
				.concat(),
			),
			(
				Amf0Value::StrictArray(vec![Amf0Value::Number(332.0)]),
				[&[markers::STRICT_ARRAY_MARKER, 0, 0, 0, 1][..], &number].concat(),
			),
		] {
			assert_eq!(serialize(&vec![value.clone()]).unwrap(), bytes, "{value:?}");
			assert_eq!(deserialize(&mut bytes.as_slice()).unwrap(), vec![value]);
		}
	}

	#[test]
	fn error_when_string_length_greater_than_u16() {
		let long = "a".repeat(usize::from(u16::MAX) + 1);
		for value in [
			Amf0Value::Utf8String(long.clone()),
			Amf0Value::Object(HashMap::from([(long, Amf0Value::Null)])),
		] {
			assert!(matches!(
				serialize(&vec![value]),
				Err(Amf0SerializationError::NormalStringTooLong)
			));
		}
	}
}
