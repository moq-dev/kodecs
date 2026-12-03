//! Serializes values into bytes per the
//! [AMF0 specification](https://web.archive.org/web/20191226200437/https://www.adobe.com/content/dam/acom/en/devnet/pdf/amf0-file-format-specification.pdf).

use super::Amf0Value;
use super::errors::Amf0SerializationError;
use super::markers;

/// Serializes values into an amf0 encoded vector of bytes
pub fn serialize(values: &Vec<Amf0Value>) -> Result<Vec<u8>, Amf0SerializationError> {
	let mut bytes = vec![];
	for value in values {
		serialize_value(value, &mut bytes)?;
	}

	Ok(bytes)
}

fn serialize_value(value: &Amf0Value, bytes: &mut Vec<u8>) -> Result<(), Amf0SerializationError> {
	match value {
		Amf0Value::Boolean(value) => bytes.extend([markers::BOOLEAN_MARKER, u8::from(*value)]),
		Amf0Value::Null => bytes.push(markers::NULL_MARKER),
		Amf0Value::Undefined => bytes.push(markers::UNDEFINED_MARKER),
		Amf0Value::Number(value) => {
			bytes.push(markers::NUMBER_MARKER);
			bytes.extend_from_slice(&value.to_be_bytes());
		}
		Amf0Value::Utf8String(value) => {
			bytes.push(markers::STRING_MARKER);
			write_string(bytes, value)?;
		}
		Amf0Value::Object(properties) => {
			bytes.push(markers::OBJECT_MARKER);
			for (name, value) in properties {
				write_string(bytes, name)?;
				serialize_value(value, bytes)?;
			}
			bytes.extend_from_slice(&markers::UTF_8_EMPTY_MARKER.to_be_bytes());
			bytes.push(markers::OBJECT_END_MARKER);
		}
		Amf0Value::StrictArray(values) => {
			bytes.push(markers::STRICT_ARRAY_MARKER);
			bytes.extend_from_slice(&(values.len() as u32).to_be_bytes());
			for value in values {
				serialize_value(value, bytes)?;
			}
		}
	}
	Ok(())
}

fn write_string(bytes: &mut Vec<u8>, value: &str) -> Result<(), Amf0SerializationError> {
	let len = u16::try_from(value.len()).map_err(|_| Amf0SerializationError::NormalStringTooLong)?;
	bytes.extend_from_slice(&len.to_be_bytes());
	bytes.extend_from_slice(value.as_bytes());
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::super::Amf0Value;
	use super::super::errors::Amf0SerializationError;
	use super::super::markers;
	use super::serialize;
	use byteorder::{BigEndian, WriteBytesExt};
	use std::collections::HashMap;

	#[test]
	fn can_serialize_strict_array() {
		let number: f64 = 332.0;

		let value = Amf0Value::Number(number);

		let input = vec![Amf0Value::StrictArray(vec![value])];

		let result = serialize(&input).unwrap();

		let mut expected = vec![];

		expected.write_u8(markers::STRICT_ARRAY_MARKER).unwrap();
		expected.write_u32::<BigEndian>(1).unwrap();
		expected.write_u8(markers::NUMBER_MARKER).unwrap();
		expected.write_f64::<BigEndian>(number).unwrap();

		assert_eq!(result, expected);
	}

	#[test]
	fn can_serialize_number() {
		let number: f64 = 332.0;

		let input = vec![Amf0Value::Number(number)];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.write_u8(markers::NUMBER_MARKER).unwrap();
		expected.write_f64::<BigEndian>(number).unwrap();

		assert_eq!(result, expected);
	}

	#[test]
	fn can_serialize_true_boolean() {
		let input = vec![Amf0Value::Boolean(true)];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.write_u8(markers::BOOLEAN_MARKER).unwrap();
		expected.write_u8(1).unwrap();

		assert_eq!(result, expected);
	}

	#[test]
	fn can_serialize_false_boolean() {
		let input = vec![Amf0Value::Boolean(false)];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.write_u8(markers::BOOLEAN_MARKER).unwrap();
		expected.write_u8(0).unwrap();

		assert_eq!(result, expected);
	}

	#[test]
	fn can_serialize_string() {
		let value = "test";

		let input = vec![Amf0Value::Utf8String(value.to_string())];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.write_u8(markers::STRING_MARKER).unwrap();
		expected.write_u16::<BigEndian>(value.len() as u16).unwrap();
		expected.extend(value.as_bytes());

		assert_eq!(result, expected);
	}

	#[test]
	fn can_serialize_null() {
		let input = vec![Amf0Value::Null];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.write_u8(markers::NULL_MARKER).unwrap();

		assert_eq!(result, expected);
	}

	#[test]
	fn can_serialize_object() {
		const NUMBER: f64 = 332.0;

		let mut properties = HashMap::new();
		properties.insert("test".to_string(), Amf0Value::Number(NUMBER));

		let input = vec![Amf0Value::Object(properties)];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.push(markers::OBJECT_MARKER);
		expected.write_u16::<BigEndian>(4).unwrap();
		expected.extend("test".as_bytes());
		expected.push(markers::NUMBER_MARKER);
		expected.write_f64::<BigEndian>(NUMBER).unwrap();
		expected.write_u16::<BigEndian>(markers::UTF_8_EMPTY_MARKER).unwrap();
		expected.push(markers::OBJECT_END_MARKER);

		assert_eq!(result, expected);
	}

	#[test]
	fn error_when_string_length_greater_than_u16() {
		let mut value = String::new();
		let max = (u16::MAX as u32) + 1;
		for _ in 0..max {
			value.push('a');
		}

		let input = vec![Amf0Value::Utf8String(value)];
		let result = serialize(&input);

		assert!(matches!(result, Err(Amf0SerializationError::NormalStringTooLong)));
	}

	#[test]
	fn error_when_property_name_length_greater_than_u16() {
		let name = "a".repeat(usize::from(u16::MAX) + 1);
		let properties = HashMap::from([(name, Amf0Value::Null)]);
		let result = serialize(&vec![Amf0Value::Object(properties)]);

		assert!(matches!(result, Err(Amf0SerializationError::NormalStringTooLong)));
	}

	#[test]
	fn can_serialize_undefined() {
		let input = vec![Amf0Value::Undefined];
		let result = serialize(&input).unwrap();

		let mut expected = vec![];
		expected.write_u8(markers::UNDEFINED_MARKER).unwrap();

		assert_eq!(result, expected);
	}
}
