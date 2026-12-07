use kodecs_rtmp::amf0::Amf0Value;
use kodecs_rtmp::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionEvent, ClientSessionResult, FourCcSupport,
	ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionResult,
};
use std::collections::HashMap;
use std::time::Duration;

#[test]
fn connect_result_reports_capabilities_from_a_server_session() {
	let (mut server, initial) = ServerSession::new(ServerSessionConfig::new()).unwrap();
	let mut client = ClientSession::new(ClientSessionConfig::new());
	for result in initial {
		if let ServerSessionResult::OutboundResponse(packet) = result {
			let (ClientSessionAny::Disconnected(next), _) = client.handle_input(&packet.bytes, Duration::ZERO).unwrap()
			else {
				panic!("client should remain Disconnected during server setup");
			};
			client = next;
		}
	}
	server.set_connect_response_properties(HashMap::from([
		("capsEx".into(), Amf0Value::Number(3.0)),
		(
			"videoFourCcInfoMap".into(),
			fourcc_map([("hvc1", 4.0), ("av01", 1.0), ("vp09", 5.0), ("avc1", 2.0)]),
		),
		("audioFourCcInfoMap".into(), fourcc_map([("*", 4.0)])),
	]));
	let ClientSessionResult::OutboundResponse(connect) = client
		.request_connection("live".into(), Duration::from_millis(23))
		.unwrap()
	else {
		panic!("expected a connect command");
	};
	let (ServerSessionAny::ConnectRequested(server), _requests) =
		server.handle_input(&connect.bytes, Duration::from_millis(31)).unwrap()
	else {
		panic!("server should transition to ConnectRequested");
	};
	let (_server, responses) = server.accept_connect(Duration::from_millis(32)).unwrap();
	let mut client = ClientSessionAny::from(client);
	let mut events = Vec::new();
	for result in responses {
		if let ServerSessionResult::OutboundResponse(packet) = result {
			let (next, results) = client.handle_input(&packet.bytes, Duration::from_millis(57)).unwrap();
			client = next;
			events.extend(results.into_iter().filter_map(|result| match result {
				ClientSessionResult::RaisedEvent(event) => Some(event),
				_ => None,
			}));
		}
	}
	assert!(matches!(client, ClientSessionAny::Connected(_)));
	assert_eq!(
		events,
		[ClientSessionEvent::ConnectionRequestAccepted {
			caps_ex: 3,
			video_fourccs: Some(FourCcSupport {
				any: false,
				fourccs: vec![*b"av01", *b"hvc1", *b"vp09"],
			}),
			audio_fourccs: Some(FourCcSupport {
				any: true,
				fourccs: vec![],
			}),
		}]
	);
}

fn fourcc_map<const N: usize>(entries: [(&str, f64); N]) -> Amf0Value {
	Amf0Value::Object(
		entries
			.into_iter()
			.map(|(name, mask)| (name.into(), Amf0Value::Number(mask)))
			.collect(),
	)
}
