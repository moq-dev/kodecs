use super::owned::Command;
use super::*;
use crate::amf0::{Amf0DeserializationError, Value, Values};

fn payload(type_id: u8, data: &'static [u8]) -> MessagePayload {
	MessagePayload {
		type_id,
		data: Bytes::from_static(data),
		..MessagePayload::new()
	}
}

/// Only an AMF3 command (type 17) carries a format byte before its AMF0 body. A type-15
/// payload is AMF3 data, so stripping its first byte would read AMF3 as AMF0.
#[test]
fn only_amf3_commands_strip_their_leading_zero() {
	let command = payload(17, b"\x00\x02\x00\x01x\x00\x3f\xf0\x00\x00\x00\x00\x00\x00\x05");
	assert!(matches!(
		command.command(),
		Ok(Some(Command {
			name: "x",
			transaction_id: 1.0,
			object: Value::Null,
			..
		}))
	));
	// The zero is part of AMF3 data, and of an AMF0 command it is a number's marker.
	for (type_id, reads) in [(15, true), (18, true), (20, false)] {
		assert_eq!(matches!(payload(type_id, b"\x00\x05").command(), Ok(None)), reads);
	}
}

/// Values nest up to 64 deep, and deeper ones are refused without recursing.
#[test]
fn nesting_is_bounded() {
	const COMMAND: &[u8] = b"\x02\x00\x01x\x00\x3f\xf0\x00\x00\x00\x00\x00\x00";
	// A bounded stack, so unbounded recursion overflows instead of passing on a large default.
	let check = || {
		// An object, an ECMA array, and a strict array, each opening the value inside it, with
		// what closes it.
		let containers: [(&[u8], &[u8]); 3] = [
			(b"\x03\x00\x01k", b"\x00\x00\x09"),
			(b"\x08\x00\x00\x00\x01\x00\x01k", b"\x00\x00\x09"),
			(b"\x0a\x00\x00\x00\x01", b""),
		];
		for (open, close) in containers {
			for depth in [64, 65, 100_000] {
				let value = [&open.repeat(depth)[..], b"\x05", &close.repeat(depth)].concat();
				let refused =
					|error: Amf0DeserializationError| matches!(error, Amf0DeserializationError::MaxDepthExceeded);
				let data = Values::decode(&value).err().map(refused);
				assert_eq!(data, (depth > 64).then_some(true), "{open:?} to {depth}");
				let command = MessagePayload {
					type_id: 20,
					data: [COMMAND, &value].concat().into(),
					..MessagePayload::new()
				};
				let command = command.command().err().map(|error| match error {
					MessageDeserializationError::Amf0DeserializationError(error) => refused(error),
					_ => false,
				});
				assert_eq!(command, (depth > 64).then_some(true), "{open:?} to {depth}");
			}
		}
	};
	let thread = std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(check);
	thread.unwrap().join().unwrap();
}
