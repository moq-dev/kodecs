use super::allocation::measure;
use super::*;
use proptest::prelude::*;

/// Owned values the serializer can encode. NaN is left out because it never equals itself.
fn value() -> impl Strategy<Value = Amf0Value> {
	let leaf = prop_oneof![
		any::<f64>()
			.prop_filter("NaN never equals itself", |number| !number.is_nan())
			.prop_map(Amf0Value::Number),
		any::<bool>().prop_map(Amf0Value::Boolean),
		".{0,12}".prop_map(Amf0Value::Utf8String),
		Just(Amf0Value::Null),
		Just(Amf0Value::Undefined),
	];
	leaf.prop_recursive(4, 48, 6, |inner| {
		prop_oneof![
			prop::collection::hash_map(".{0,8}", inner.clone(), 0..6).prop_map(Amf0Value::Object),
			prop::collection::vec(inner, 0..6).prop_map(Amf0Value::StrictArray),
		]
	})
}

/// Visits every nested value through the borrowed views, allocating nothing.
fn walk(value: Value<'_>) -> usize {
	match value {
		Value::Object(properties) => 1 + properties.map(|(_, value)| walk(value)).sum::<usize>(),
		Value::StrictArray(values) => 1 + values.map(walk).sum::<usize>(),
		_ => 1,
	}
}

fn count(value: &Amf0Value) -> usize {
	match value {
		Amf0Value::Object(properties) => 1 + properties.values().map(count).sum::<usize>(),
		Amf0Value::StrictArray(values) => 1 + values.iter().map(count).sum::<usize>(),
		_ => 1,
	}
}

proptest! {
	/// The borrowed views decode exactly what the owned serializer encoded, and reading
	/// every nested value through them allocates nothing.
	#[test]
	fn borrowed_views_match_owned_values(values in prop::collection::vec(value(), 0..6)) {
		let bytes = serialize(&values).unwrap();
		let decoded = Values::decode(&bytes).unwrap();
		prop_assert_eq!(decoded.len(), values.len());
		prop_assert_eq!(decoded.map(Value::into_owned).collect::<Vec<_>>(), values.clone());

		let (visited, peak) = measure(|| Values::decode(&bytes).map(|values| values.map(walk).sum::<usize>()));
		prop_assert_eq!(visited.unwrap(), values.iter().map(count).sum::<usize>());
		prop_assert_eq!(peak, 0);
	}

	/// AMF0 2.3: a boolean is false only when its byte is zero.
	#[test]
	fn any_nonzero_boolean_byte_is_true(byte in any::<u8>()) {
		let bytes = [markers::BOOLEAN_MARKER, byte];
		let decoded: Vec<_> = Values::decode(&bytes).unwrap().collect();
		prop_assert!(matches!(decoded[..], [Value::Boolean(value)] if value == (byte != 0)));
	}
}

#[test]
fn nested_invalid_utf8_reports_the_rejected_string() {
	let bytes = b"\x03\0\x01x\x0a\0\0\0\x01\x02\0\x02a\xff\0\0\x09";
	let Err(Amf0DeserializationError::StringParseError(error)) = Values::decode(bytes) else {
		panic!("expected a UTF-8 error");
	};
	assert_eq!(error.valid_up_to(), 1);
	assert_eq!(error.error_len(), Some(1));
}

/// Sessions report some errors without the message, so the rejected string can lie outside it.
#[test]
fn an_invalid_string_outside_the_message_is_a_typed_error() {
	use crate::api::Amf0Error::InvalidString;
	for (bytes, len, remaining) in [
		(&[][..], 0, 0),
		(&[], 1, 0),
		(&[], 0, 1),
		(&[], usize::MAX, usize::MAX),
		(b"a\xff", 3, 0),
		(b"a\xff", 1, 2),
		(b"a\xff", 1, usize::MAX),
		// Not the string that the core rejected, as this is UTF-8.
		(b"a\xff", 1, 1),
	] {
		let error = Values::error(bytes, InvalidString(len, remaining));
		assert!(
			matches!(&error, Amf0DeserializationError::BufferReadError(error) if error.kind() == std::io::ErrorKind::InvalidData),
			"{bytes:?} {len} {remaining}: {error:?}"
		);
	}
	let error = Values::error(b"a\xffb", InvalidString(2, 1));
	assert!(matches!(error, Amf0DeserializationError::StringParseError(error) if error.valid_up_to() == 1));
}

/// The bytes that a plain walk in iteration order gives.
fn walked(value: &Amf0Value, out: &mut Vec<u8>) {
	let name = |name: &str, out: &mut Vec<u8>| {
		out.extend_from_slice(&(name.len() as u16).to_be_bytes());
		out.extend_from_slice(name.as_bytes());
	};
	match value {
		Amf0Value::Number(value) => {
			out.push(markers::NUMBER_MARKER);
			out.extend_from_slice(&value.to_be_bytes());
		}
		Amf0Value::Boolean(value) => out.extend_from_slice(&[markers::BOOLEAN_MARKER, u8::from(*value)]),
		Amf0Value::Utf8String(value) => {
			out.push(markers::STRING_MARKER);
			name(value, out);
		}
		Amf0Value::Object(properties) => {
			out.push(markers::OBJECT_MARKER);
			for (key, value) in properties {
				name(key, out);
				walked(value, out);
			}
			out.extend_from_slice(&[0, 0, markers::OBJECT_END_MARKER]);
		}
		Amf0Value::StrictArray(values) => {
			out.push(markers::STRICT_ARRAY_MARKER);
			out.extend_from_slice(&(values.len() as u32).to_be_bytes());
			values.iter().for_each(|value| walked(value, out));
		}
		Amf0Value::Null => out.push(markers::NULL_MARKER),
		Amf0Value::Undefined => out.push(markers::UNDEFINED_MARKER),
	}
}

proptest! {
	/// Objects keep the map's iteration order, and containers end where a recursive walk ends them.
	#[test]
	fn the_writer_matches_a_recursive_walk(values in prop::collection::vec(value(), 0..6)) {
		let mut expected = Vec::new();
		values.iter().for_each(|value| walked(value, &mut expected));
		prop_assert_eq!(serialize(&values).unwrap(), expected);
	}
}

/// Only the decoder limits nesting.
#[test]
fn containers_deeper_than_the_decoder_reads_still_serialize() {
	let mut value = Amf0Value::Null;
	for _ in 0..1000 {
		value = Amf0Value::StrictArray(vec![value]);
	}
	let bytes = serialize(&vec![value]).unwrap();
	assert_eq!(bytes, [&[10, 0, 0, 0, 1].repeat(1000)[..], &[5]].concat());
	assert!(matches!(
		Values::decode(&bytes),
		Err(Amf0DeserializationError::MaxDepthExceeded)
	));
}

/// A failed value leaves what came before it, and a container has to get all of its values.
#[test]
fn the_writer_keeps_only_whole_values() {
	use crate::api::{EncodeError, Item, Writer};
	let long = "a".repeat(65536);
	let mut writer = Writer::new();
	writer.put("", Item::Object(2)).unwrap();
	writer.put("a", Item::Null).unwrap();
	assert!(matches!(
		writer.put("b", Item::Utf8String(&long)),
		Err(EncodeError::StringTooLong)
	));
	assert!(matches!(writer.finish(), Err(EncodeError::Invalid(_))));
	writer.put("b", Item::StrictArray(0)).unwrap();
	assert_eq!(
		writer.finish().unwrap(),
		[3, 0, 1, b'a', 5, 0, 1, b'b', 10, 0, 0, 0, 0, 0, 0, 9]
	);
}
