//! Validated views into a message. Containers retain their encoded bytes instead
//! of allocating a node for every value the peer supplies.

use super::Amf0DeserializationError as Error;
use crate::api;

/// One decoded AMF0 value borrowing from the validated message.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Value<'a> {
	/// An IEEE 754 double (marker `0x00`).
	Number(f64),
	/// A boolean (marker `0x01`); any nonzero byte is `true`.
	Boolean(bool),
	/// A UTF-8 string of at most 65,535 bytes (marker `0x02`).
	Utf8String(&'a str),
	/// An anonymous object (marker `0x03`) or an ECMA array (marker `0x08`), whose
	/// advisory count is ignored.
	Object(Properties<'a>),
	/// A strict array (marker `0x0A`).
	StrictArray(Values<'a>),
	/// The null value (marker `0x05`).
	Null,
	/// The undefined value (marker `0x06`).
	Undefined,
}

/// A validated sequence of AMF0 values, iterated in encoded order.
#[derive(Clone, Copy, Debug)]
pub struct Values<'a> {
	bytes: &'a [u8],
	count: usize,
}

/// The validated properties of an AMF0 object, iterated as `(name, value)` pairs in
/// encoded order, duplicates included.
#[derive(Clone, Copy, Debug)]
pub struct Properties<'a> {
	bytes: &'a [u8],
}

impl<'a> Values<'a> {
	#[cfg(test)]
	fn wire(self) -> api::Values<'a> {
		api::Values::resume(self.bytes, self.count)
	}

	/// Validate the entire message, including fields no caller will read.
	pub fn decode(bytes: &'a [u8]) -> Result<Self, Error> {
		api::Values::decode(bytes)
			.map(Self::from_wire)
			.map_err(|error| Self::error(bytes, error))
	}

	pub(crate) fn error(bytes: &[u8], error: api::Amf0Error) -> Error {
		match error {
			api::Amf0Error::MaxDepthExceeded => Error::MaxDepthExceeded,
			api::Amf0Error::UnknownMarker(marker) => Error::UnknownMarker { marker },
			api::Amf0Error::UnexpectedEof => Error::UnexpectedEof,
			api::Amf0Error::InvalidString(len, remaining) => {
				// Recreate the public Utf8Error from exactly the rejected string or name. Callers that
				// cannot cite the message pass no bytes.
				let rejected = bytes.len().checked_sub(remaining).and_then(|end| {
					let start = end.checked_sub(len)?;
					std::str::from_utf8(bytes.get(start..end)?).err()
				});
				match rejected {
					Some(error) => Error::StringParseError(error),
					None => Error::BufferReadError(std::io::ErrorKind::InvalidData.into()),
				}
			}
			api::Amf0Error::OutOfMemory => Error::OutOfMemory,
		}
	}

	pub(crate) fn from_wire(values: api::Values<'a>) -> Self {
		Self {
			bytes: values.remaining(),
			count: values.len(),
		}
	}

	/// Whether all top-level values have been read.
	pub fn is_empty(&self) -> bool {
		self.count == 0
	}

	/// How many top-level values remain unread.
	pub fn len(&self) -> usize {
		self.count
	}
}

impl<'a> Iterator for Values<'a> {
	type Item = Value<'a>;

	fn next(&mut self) -> Option<Self::Item> {
		let mut values = api::Values::resume(self.bytes, self.count);
		let value = values.next().expect("validated AMF0 sequence")?;
		*self = Self::from_wire(values);
		Some(Value::from_wire(value))
	}
}

impl<'a> Iterator for Properties<'a> {
	type Item = (&'a str, Value<'a>);

	fn next(&mut self) -> Option<Self::Item> {
		let mut properties = api::Properties::resume(self.bytes);
		let property = properties.next().expect("validated AMF0 properties")?;
		self.bytes = properties.remaining();
		Some((property.name(), Value::from_wire(property.value())))
	}
}

impl<'a> Properties<'a> {
	/// The value of the last property named `name`, as a peer's later duplicate overrides
	/// an earlier one.
	pub fn get(self, name: &str) -> Option<Value<'a>> {
		api::Properties::resume(self.bytes)
			.get(name)
			.expect("validated AMF0 properties")
			.map(Value::from_wire)
	}
}

impl<'a> Value<'a> {
	/// The native view, for tests to call the core with what they decoded.
	#[cfg(test)]
	pub(crate) fn wire(self) -> api::Value<'a> {
		match self {
			Self::Number(number) => api::Value::Number(number.to_bits()),
			Self::Boolean(value) => api::Value::Boolean(value),
			Self::Utf8String(text) => api::Value::Utf8String(text),
			Self::Object(properties) => api::Value::Object(api::Properties::resume(properties.bytes)),
			Self::StrictArray(items) => api::Value::StrictArray(items.wire()),
			Self::Null => api::Value::Null,
			Self::Undefined => api::Value::Undefined,
		}
	}

	pub(crate) fn from_wire(value: api::Value<'a>) -> Self {
		match value {
			api::Value::Number(bits) => Self::Number(f64::from_bits(bits)),
			api::Value::Boolean(value) => Self::Boolean(value),
			api::Value::Utf8String(text) => Self::Utf8String(text),
			api::Value::Object(properties) => Self::Object(Properties {
				bytes: properties.remaining(),
			}),
			api::Value::StrictArray(values) => Self::StrictArray(Values::from_wire(values)),
			api::Value::Null => Self::Null,
			api::Value::Undefined => Self::Undefined,
		}
	}

	/// The number, if this is a [`Value::Number`].
	pub fn get_number(self) -> Option<f64> {
		if let Self::Number(value) = self {
			Some(value)
		} else {
			None
		}
	}

	/// The boolean, if this is a [`Value::Boolean`].
	pub fn get_boolean(self) -> Option<bool> {
		if let Self::Boolean(value) = self {
			Some(value)
		} else {
			None
		}
	}

	/// The string, if this is a [`Value::Utf8String`].
	pub fn get_string(self) -> Option<&'a str> {
		if let Self::Utf8String(value) = self {
			Some(value)
		} else {
			None
		}
	}

	/// The properties, if this is a [`Value::Object`].
	pub fn get_object_properties(self) -> Option<Properties<'a>> {
		if let Self::Object(value) = self {
			Some(value)
		} else {
			None
		}
	}
}

/// Decode every value in `bytes` into owned values.
#[cfg(test)]
pub fn deserialize<R: std::io::Read>(bytes: &mut R) -> Result<Vec<super::Amf0Value>, Error> {
	let mut input = Vec::new();
	bytes.read_to_end(&mut input)?;
	Ok(Values::decode(&input)?.map(Value::into_owned).collect())
}

#[cfg(any(test, feature = "fuzz"))]
impl Value<'_> {
	pub(crate) fn into_owned(self) -> super::Amf0Value {
		use super::Amf0Value;
		match self {
			Self::Number(value) => Amf0Value::Number(value),
			Self::Boolean(value) => Amf0Value::Boolean(value),
			Self::Utf8String(value) => Amf0Value::Utf8String(value.to_owned()),
			Self::Object(properties) => Amf0Value::Object(
				properties
					.map(|(key, value)| (key.to_owned(), value.into_owned()))
					.collect(),
			),
			Self::StrictArray(values) => Amf0Value::StrictArray(values.map(Value::into_owned).collect()),
			Self::Null => Amf0Value::Null,
			Self::Undefined => Amf0Value::Undefined,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::super::Amf0Value;
	use super::super::errors::Amf0DeserializationError;
	use super::super::markers;
	use super::deserialize;
	use std::collections::HashMap;
	use std::io::{Cursor, Read};

	#[test]
	fn can_deserialize_emca_array() {
		let mut vector = vec![];
		vector.push(markers::ECMA_ARRAY_MARKER);
		vector.extend_from_slice(&(2_u32).to_be_bytes());
		vector.extend_from_slice(&(5_u16).to_be_bytes());
		vector.extend("test1".as_bytes());
		vector.push(markers::NUMBER_MARKER);
		vector.extend_from_slice(&(1.0_f64).to_be_bytes());
		vector.extend_from_slice(&(5_u16).to_be_bytes());
		vector.extend("test2".as_bytes());
		vector.push(markers::STRING_MARKER);
		vector.extend_from_slice(&(6_u16).to_be_bytes());
		vector.extend("second".as_bytes());
		vector.extend_from_slice(&(markers::UTF_8_EMPTY_MARKER).to_be_bytes());
		vector.push(markers::OBJECT_END_MARKER);

		let mut input = Cursor::new(vector);
		let result = deserialize(&mut input).unwrap();

		let mut properties = HashMap::new();
		properties.insert("test1".to_string(), Amf0Value::Number(1.0));
		properties.insert("test2".to_string(), Amf0Value::Utf8String("second".to_string()));

		let expected = vec![Amf0Value::Object(properties)];
		assert_eq!(result, expected);
	}

	fn assert_eof(result: Result<Vec<Amf0Value>, Amf0DeserializationError>) {
		match result {
			Err(Amf0DeserializationError::UnexpectedEof) => {}
			other => panic!("expected UnexpectedEof, got {other:?}"),
		}
	}

	#[test]
	fn truncated_string_errors() {
		let mut vector = vec![markers::STRING_MARKER];
		vector.extend_from_slice(&(16_u16).to_be_bytes());
		vector.push(b'a');

		assert_eof(deserialize(&mut Cursor::new(vector)));
	}

	#[test]
	fn truncated_property_name_errors() {
		// The name declares one byte more than the rest of the input holds.
		let mut name = vec![markers::OBJECT_MARKER];
		name.extend_from_slice(&(17_u16).to_be_bytes());
		name.extend("test".as_bytes());

		let mut rest = vec![markers::NUMBER_MARKER];
		rest.extend_from_slice(&(1.0_f64).to_be_bytes());
		rest.extend_from_slice(&(markers::UTF_8_EMPTY_MARKER).to_be_bytes());
		rest.push(markers::OBJECT_END_MARKER);

		// A chained reader returns a short read at the boundary, so a single `read`
		// would pad the name with NULs and still find a value after it.
		assert_eof(deserialize(&mut name.as_slice().chain(rest.as_slice())));
	}
}

#[cfg(test)]
mod bounds {
	use super::super::markers;
	use super::*;
	use crate::amf0::allocation::measure;

	#[test]
	fn views_allocate_nothing_for_dense_values_and_properties() {
		for size in [1024, 65536, 0x00ff_ffff] {
			let nulls = vec![markers::NULL_MARKER; size];
			let (values, peak) = measure(|| Values::decode(&nulls).unwrap());
			assert_eq!(values.len(), size);
			assert_eq!(peak, 0);
		}

		let mut properties = vec![markers::OBJECT_MARKER];
		for index in 0..65536u32 {
			let name = index.to_string();
			properties.extend_from_slice(&(name.len() as u16).to_be_bytes());
			properties.extend_from_slice(name.as_bytes());
			properties.push(markers::NULL_MARKER);
		}
		properties.extend_from_slice(&[0, 0, markers::OBJECT_END_MARKER]);
		let (_, peak) = measure(|| {
			let Value::Object(object) = Values::decode(&properties).unwrap().next().unwrap() else {
				panic!()
			};
			assert_eq!(object.count(), 65536);
		});
		assert_eq!(peak, 0);
	}

	#[test]
	fn skipped_containers_are_fully_validated() {
		for bytes in [
			vec![markers::STRICT_ARRAY_MARKER, 0, 0, 0, 2, markers::NULL_MARKER],
			vec![markers::STRICT_ARRAY_MARKER, 0xff, 0xff, 0xff, 0xff],
			vec![markers::OBJECT_MARKER, 0, 1, b'a', markers::NULL_MARKER],
			vec![markers::OBJECT_MARKER, 0, 1, 0xff, markers::NULL_MARKER, 0, 0, 9],
			vec![markers::STRING_MARKER, 0, 1, 0xff],
			vec![markers::OBJECT_END_MARKER],
			vec![markers::NULL_MARKER, 0xff],
		] {
			assert!(Values::decode(&bytes).is_err(), "accepted {bytes:?}");
		}
		for depth in [64, 65] {
			let mut bytes = Vec::new();
			for _ in 0..depth {
				bytes.extend_from_slice(&[markers::STRICT_ARRAY_MARKER, 0, 0, 0, 1]);
			}
			bytes.push(markers::NULL_MARKER);
			assert_eq!(Values::decode(&bytes).is_ok(), depth == 64);
		}
	}

	#[test]
	fn object_views_preserve_empty_names_and_last_values() {
		let bytes = [
			markers::OBJECT_MARKER,
			0,
			0,
			markers::NULL_MARKER,
			0,
			1,
			b'a',
			markers::NULL_MARKER,
			0,
			1,
			b'a',
			markers::BOOLEAN_MARKER,
			1,
			0,
			0,
			markers::OBJECT_END_MARKER,
		];
		let Value::Object(object) = Values::decode(&bytes).unwrap().next().unwrap() else {
			panic!()
		};
		assert!(matches!(object.get(""), Some(Value::Null)));
		assert!(matches!(object.get("a"), Some(Value::Boolean(true))));
	}
}
