use super::*;
use crate::amf0::{self, Amf0Value, Values};

fn object<const N: usize>(properties: [(&str, Amf0Value); N]) -> Amf0Value {
	Amf0Value::Object(properties.map(|(name, value)| (name.to_owned(), value)).into())
}

fn parse(object: Amf0Value) -> Connected {
	let encoded = amf0::serialize(&vec![object]).unwrap();
	Connected::parse(Values::decode(&encoded).unwrap().next().unwrap().wire()).unwrap()
}

fn support(fourccs: &[&[u8; 4]]) -> Option<FourCcSupport> {
	Some(FourCcSupport {
		any: false,
		fourccs: fourccs.iter().map(|fourcc| **fourcc).collect(),
	})
}

/// A server that advertised no codecs differs from one that said it takes none.
#[test]
fn absent_and_empty_advertisements_differ() {
	let list = Amf0Value::StrictArray(vec![Amf0Value::Utf8String("hvc1".into())]);
	for absent in [Amf0Value::Null, Amf0Value::Undefined] {
		assert_eq!(
			parse(object([
				("videoFourCcInfoMap", absent.clone()),
				("audioFourCcInfoMap", absent.clone()),
				("fourCcList", absent.clone()),
			])),
			Connected::default()
		);
		let listed = parse(object([
			("videoFourCcInfoMap", absent.clone()),
			("fourCcList", list.clone()),
		]));
		assert_eq!(listed.video_fourccs, support(&[b"hvc1"]));
		assert_eq!(listed.audio_fourccs, None);
		assert_eq!(parse(absent), Connected::default());
	}
	// A map wins over the list even where nothing in it can be decoded or forwarded.
	for map in [
		object([]),
		object([("hvc1", Amf0Value::Number(2.0)), ("av01", Amf0Value::Number(0.0))]),
	] {
		let connected = parse(object([
			("videoFourCcInfoMap", map.clone()),
			("audioFourCcInfoMap", map),
			("fourCcList", list.clone()),
		]));
		assert_eq!(connected.video_fourccs, support(&[]));
		assert_eq!(connected.audio_fourccs, support(&[]));
	}
}

/// Of a repeated key only the last value counts, at both levels, even one that means nothing.
#[test]
fn the_last_value_of_a_key_counts() {
	use Amf0Value::Number;
	let property = |name: &str, value: Amf0Value| {
		let length = (name.len() as u16).to_be_bytes();
		[&length[..], name.as_bytes(), &amf0::serialize(&vec![value]).unwrap()].concat()
	};
	for last in [Number(-1.0), Number(f64::NAN), Amf0Value::Boolean(true)] {
		// Encoded by hand, as an owned object cannot repeat a key.
		let codecs = [
			("hvc1", Number(4.0)),
			("hvc1", Number(2.0)),
			("av01", Number(2.0)),
			("av01", Number(4.0)),
			("*", Number(4.0)),
			("*", Amf0Value::Null),
			("xyz", Number(4.0)),
			("abcde", Number(4.0)),
		];
		let codecs = codecs.map(|(name, value)| property(name, value)).concat();
		let encoded = [
			b"\x03",
			&property("capsEx", Number(3.0))[..],
			&property("capsEx", last),
			b"\x00\x12videoFourCcInfoMap\x03",
			&codecs,
			b"\x00\x00\x09\x00\x00\x09",
		]
		.concat();
		let connected = Connected::parse(Values::decode(&encoded).unwrap().next().unwrap().wire()).unwrap();
		assert_eq!(connected.caps_ex, 0);
		assert_eq!(connected.video_fourccs, support(&[b"av01"]));
	}
}
