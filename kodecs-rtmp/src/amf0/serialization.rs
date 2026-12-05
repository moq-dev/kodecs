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
