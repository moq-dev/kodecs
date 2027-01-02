//! Compare the public views with an eager reader of the pre-cursor wire format.
//! Keep duplicates, NaN bits and error locations observable.
use kodecs_rtmp::amf0::{Amf0DeserializationError as Error, Properties, Value, Values};

#[test]
fn covariant_views() {
	fn shorten<'a, 'b: 'a>(v: Values<'b>, p: Properties<'b>) -> (Values<'a>, Properties<'a>) {
		(v, p)
	}
	let mut v = Values::decode(&[3, 0, 0, 9]).unwrap();
	let p = v.next().unwrap().get_object_properties().unwrap();
	let (mut v, mut p) = shorten(v, p);
	assert!(v.next().is_none() && p.next().is_none());
}

#[derive(Debug, PartialEq, Eq)]
enum Node<'a> {
	Number(u64),
	Boolean(bool),
	Text(&'a str),
	Object(Vec<(&'a str, Self)>),
	Array(Vec<Self>),
	Null,
	Undefined,
}

fn walk(value: Value<'_>, check_lookup: bool) -> Node<'_> {
	match value {
		Value::Number(n) => Node::Number(n.to_bits()),
		Value::Boolean(b) => Node::Boolean(b),
		Value::Utf8String(s) => Node::Text(s),
		Value::Object(properties) => {
			let pairs: Vec<_> = properties.map(|(name, v)| (name, walk(v, check_lookup))).collect();
			if let Some((name, _)) = pairs.first().filter(|_| check_lookup) {
				let last = pairs.iter().rev().find(|p| p.0 == *name).unwrap();
				assert_eq!(properties.get(name).map(|v| walk(v, false)).as_ref(), Some(&last.1));
			}
			Node::Object(pairs)
		}
		Value::StrictArray(items) => Node::Array(walk_all(items, check_lookup)),
		Value::Null => Node::Null,
		Value::Undefined => Node::Undefined,
		_ => panic!("unexpected marker"),
	}
}

fn walk_all(mut values: Values<'_>, check_lookup: bool) -> Vec<Node<'_>> {
	let len = values.len();
	let mut out = Vec::new();
	while let Some(item) = values.next() {
		out.push(walk(item, check_lookup));
		assert_eq!(values.len() + out.len(), len);
	}
	assert!(values.is_empty() && values.next().is_none());
	out
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], Error> {
	let (front, rest) = bytes.split_at_checked(n).ok_or(Error::UnexpectedEof)?;
	*bytes = rest;
	Ok(front)
}

fn string<'a>(bytes: &mut &'a [u8]) -> Result<&'a str, Error> {
	let n = u16::from_be_bytes(take(bytes, 2)?.try_into().unwrap());
	Ok(str::from_utf8(take(bytes, n.into())?)?)
}

fn read<'a>(bytes: &mut &'a [u8], depth: u8) -> Result<Node<'a>, Error> {
	let marker = take(bytes, 1)?[0];
	Ok(match marker {
		0 => Node::Number(u64::from_be_bytes(take(bytes, 8)?.try_into().unwrap())),
		1 => Node::Boolean(take(bytes, 1)?[0] != 0),
		2 => Node::Text(string(bytes)?),
		3 | 8 | 10 if depth >= 64 => return Err(Error::MaxDepthExceeded),
		3 | 8 => {
			if marker == 8 {
				take(bytes, 4)?;
			}
			let mut pairs = Vec::new();
			while !bytes.starts_with(&[0, 0, 9]) {
				pairs.push((string(bytes)?, read(bytes, depth + 1)?));
			}
			take(bytes, 3)?;
			Node::Object(pairs)
		}
		5 => Node::Null,
		6 => Node::Undefined,
		10 => {
			let n = u32::from_be_bytes(take(bytes, 4)?.try_into().unwrap());
			let mut items = Vec::new();
			for _ in 0..n {
				items.push(read(bytes, depth + 1)?);
			}
			Node::Array(items)
		}
		_ => return Err(Error::UnknownMarker { marker }),
	})
}

fn reference(mut bytes: &[u8]) -> Result<Vec<Node<'_>>, Error> {
	let mut result = Vec::new();
	while !bytes.is_empty() {
		result.push(read(&mut bytes, 0)?);
	}
	Ok(result)
}

fn compare(bytes: &[u8]) {
	let actual = Values::decode(bytes).map(|v| walk_all(v, true));
	let describe = |e: Error| format!("{e:?}");
	assert_eq!(
		actual.map_err(describe),
		reference(bytes).map_err(describe),
		"{bytes:x?}"
	);
}

#[test]
fn nested_values_and_damaged_messages() {
	for depth in [0, 1, 2, 3, 4, 63, 64, 65] {
		let mut value = vec![2, 0, 2, 0xc3, 0xa9];
		for level in 0..depth {
			value = match level % 3 {
				0 => [&[10, 0, 0, 0, 2][..], &value, &[1, 255]].concat(),
				1 => [&[3, 0, 1, b'k', 5, 0, 1, b'k'][..], &value, &[0, 0, 9]].concat(),
				_ => [&[8, 0, 0, 0, 99, 0, 0][..], &value, &[0, 0, 9]].concat(),
			};
		}
		let mut message = [b"\x05".as_slice(), &value, &[0], &f64::NAN.to_be_bytes(), &[6]].concat();
		compare(&message);
		if depth <= 4 {
			for i in 0..message.len() {
				compare(&message[..i]);
				for mask in [1, 0xff] {
					message[i] ^= mask;
					compare(&message);
					message[i] ^= mask;
				}
			}
		}
	}
}
