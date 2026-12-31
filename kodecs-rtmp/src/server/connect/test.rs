use super::*;
use crate::amf0::{self, Amf0Value, Values};
use Amf0Value::Number;

fn string(value: &str) -> Amf0Value {
	Amf0Value::Utf8String(value.to_owned())
}

/// Encoded property by property, as an owned object cannot repeat a key.
fn object(properties: &[(&str, Vec<u8>)]) -> Vec<u8> {
	let mut encoded = vec![3];
	for (name, value) in properties {
		encoded.extend((name.len() as u16).to_be_bytes());
		encoded.extend(name.as_bytes());
		encoded.extend(value);
	}
	encoded.extend([0, 0, 9]);
	encoded
}

fn value(value: Amf0Value) -> Vec<u8> {
	amf0::serialize(&vec![value]).unwrap()
}

fn parse(properties: &[(&str, Vec<u8>)]) -> Option<Connect> {
	let encoded = object(properties);
	Connect::parse(Values::decode(&encoded).unwrap().next().unwrap().wire()).unwrap()
}

/// The application is reported as sent, and an absent or empty one is refused.
#[test]
fn the_app_is_reported_as_sent() {
	for app in ["some_app", "some_app/", "some_app//"] {
		assert_eq!(parse(&[("app", value(string(app)))]).unwrap().app, app);
	}
	assert_eq!(parse(&[]), None);
	assert_eq!(parse(&[("app", value(string("")))]), None);
	assert_eq!(parse(&[("app", value(Number(1.0)))]), None);
	let null = value(Amf0Value::Null);
	assert_eq!(
		Connect::parse(Values::decode(&null).unwrap().next().unwrap().wire()).unwrap(),
		None
	);
}

/// The URL is what the client sent. An absent or empty one is `None`, so nothing routes on "".
#[test]
fn the_url_and_capabilities_are_reported() {
	let app = || ("app", value(string("live")));
	let list = ["hvc1", "Opus", "hvc1"].map(string).to_vec();
	let connect = parse(&[
		app(),
		("tcUrl", value(string("rtmp://demo.example:1935/live"))),
		("capsEx", value(Number(2.0))),
		("fourCcList", value(Amf0Value::StrictArray(list))),
	])
	.unwrap();
	assert_eq!(connect.tc_url.as_deref(), Some("rtmp://demo.example:1935/live"));
	assert_eq!(connect.caps_ex, 2);
	assert_eq!(connect.video_fourccs.fourccs, [*b"Opus", *b"hvc1"]);
	assert_eq!(connect.audio_fourccs, connect.video_fourccs);
	for connect in [parse(&[app()]), parse(&[app(), ("tcUrl", value(string("")))])] {
		assert_eq!(connect.unwrap().tc_url, None);
	}
}

/// The query of a URL is where clients put a token.
#[test]
fn debug_redacts_the_url() {
	let app = || ("app", value(string("li\"ve?token=secret")));
	let url = "rtmp://user:password@demo.example/live?token=secret";
	let connect = parse(&[app(), ("tcUrl", value(string(url)))]).unwrap();
	let text = format!("{connect:?}");
	assert!(
		text.contains(r#"app: "li\"ve?[redacted]", tc_url: Some([redacted])"#),
		"{text}"
	);
	for text in [text, format!("{connect:#?}")] {
		assert!(!text.contains("demo.example") && !text.contains("secret"), "{text}");
	}
	let without = format!("{:?}", parse(&[("app", value(string("live")))]).unwrap());
	assert!(without.contains(r#"app: "live", tc_url: None"#), "{without}");
}

/// Only an info map's codecs the client can decode count, and only the last value of a repeated
/// key.
#[test]
fn maps_report_the_codecs_last_said_to_decode() {
	let codecs = object(&[
		("hvc1", value(Number(1.0))),
		("hvc1", value(Number(4.0))),
		("vp09", value(Number(1.0))),
		("vp09", value(Amf0Value::Null)),
		("Opus", value(Number(0.0))),
		("Opus", value(Number(1.0))),
		("*", value(Number(1.0))),
		("*", value(Number(0.0))),
	]);
	let list = object(&[
		("0", value(string("hvc1"))),
		("0", value(Amf0Value::Null)),
		("1", value(string("*"))),
		("1", value(string("Opus"))),
	]);
	let opus = FourCcSupport {
		any: false,
		fourccs: vec![*b"Opus"],
	};
	let none = FourCcSupport::default();
	for (name, advertised, video, audio) in [
		("videoFourCcInfoMap", &codecs, &opus, &none),
		("audioFourCcInfoMap", &codecs, &none, &opus),
		("fourCcList", &list, &opus, &opus),
	] {
		let connect = parse(&[("app", value(string("live"))), (name, advertised.clone())]).unwrap();
		assert_eq!(
			(&connect.video_fourccs, &connect.audio_fourccs),
			(video, audio),
			"{name}"
		);
	}
}
