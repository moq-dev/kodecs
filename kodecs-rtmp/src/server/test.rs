use super::*;
use crate::amf0::{self, Amf0SerializationError};
use crate::chunk_io::ChunkSerializer;
use crate::drive::server::{Answer, Seen, drive};
use crate::drive::{FRAME, HANDSHAKE, NOW, Replies, SEED, flush};
use crate::io::MAX_REPLY_BYTES;
use crate::messages::{PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::{Limit, Unsupported};
use proptest::prelude::*;

mod history;

/// The client's C0, C1, and C2. Nothing checks C2, so any 1536 bytes complete the handshake.
fn greeting() -> Vec<u8> {
	let mut bytes = crate::drive::opening(1);
	bytes.extend([0; 1536]);
	bytes
}

fn server() -> Server {
	Server::new(Config::default(), SEED)
}

/// A server past the handshake.
pub(crate) fn greeted() -> Server {
	Server(Session::new(Io::greeted(), Config::default()))
}

/// A client's publish, accepted past the handshake with everything sent.
pub(crate) fn greeted_publisher() -> Publisher {
	let mut server = greeted();
	server.io().read(&encode(&PUBLISH)).unwrap();
	let Step::Request(Request::Publish(publish)) = server.poll_request(NOW) else {
		panic!("no publish");
	};
	let mut publisher = publish.accept(NOW).unwrap();
	assert_eq!(publisher.poll_message(NOW).unwrap(), None);
	flush(publisher.io());
	publisher
}

/// One thing a client sends.
#[derive(Clone, Debug)]
enum Op {
	Connect {
		app: &'static str,
	},
	CreateStream,
	Publish {
		stream: u32,
		mode: &'static str,
	},
	Play {
		stream: u32,
		start: f64,
	},
	KeylessRequest {
		publish: bool,
	},
	CloseStream {
		stream: u32,
	},
	DeleteStream {
		stream: f64,
	},
	Media {
		type_id: u8,
		stream: u32,
		length: usize,
	},
	Ping(u32),
	Window(u32),
	Bandwidth(u32),
	ChunkSize(u32),
	Command(&'static str),
	/// A message of a type or body this crate cannot read.
	Raw {
		type_id: u8,
		data: Vec<u8>,
	},
	/// Bytes outside any chunk.
	Junk(Vec<u8>),
}

/// Encodes what a client sends.
#[derive(Default)]
struct Client {
	serializer: ChunkSerializer,
	timestamp: u32,
}

impl Client {
	fn payload(&mut self, type_id: u8, stream: u32, data: Vec<u8>) -> Vec<u8> {
		self.timestamp += 7;
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(self.timestamp),
			type_id,
			message_stream_id: stream,
			data: data.into(),
		};
		self.serializer.serialize(&payload, false).unwrap()
	}

	fn message(&mut self, message: RtmpMessage) -> Vec<u8> {
		let payload = message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
		self.payload(payload.type_id, 0, payload.data.into())
	}

	fn command(&mut self, name: &str, stream: u32, object: Amf0Value, mut arguments: Vec<Amf0Value>) -> Vec<u8> {
		let id = f64::from(self.timestamp);
		let mut values = vec![Amf0Value::Utf8String(name.into()), Amf0Value::Number(id), object];
		values.append(&mut arguments);
		self.payload(20, stream, amf0::serialize(&values).unwrap())
	}

	fn encode(&mut self, op: &Op) -> Vec<u8> {
		let string = |value: &str| Amf0Value::Utf8String(value.into());
		match *op {
			Op::Connect { app } => {
				let object = HashMap::from([
					("app".to_owned(), string(app)),
					("tcUrl".to_owned(), string("rtmp://localhost/live")),
					("objectEncoding".to_owned(), Amf0Value::Number(0.0)),
					("capsEx".to_owned(), Amf0Value::Number(2.0)),
					("fourCcList".to_owned(), string("av01,hvc1")),
				]);
				self.command("connect", 0, Amf0Value::Object(object), vec![])
			}
			Op::CreateStream => self.command("createStream", 0, Amf0Value::Null, vec![]),
			Op::Publish { stream, mode } => {
				self.command("publish", stream, Amf0Value::Null, vec![string("key"), string(mode)])
			}
			Op::Play { stream, start } => {
				let arguments = [
					Amf0Value::Number(start),
					Amf0Value::Number(9.0),
					Amf0Value::Boolean(true),
				];
				let arguments = std::iter::once(string("key")).chain(arguments).collect();
				self.command("play", stream, Amf0Value::Null, arguments)
			}
			Op::KeylessRequest { publish } => {
				self.command(if publish { "publish" } else { "play" }, 1, Amf0Value::Null, vec![])
			}
			Op::CloseStream { stream } => self.command("closeStream", stream, Amf0Value::Null, vec![]),
			Op::DeleteStream { stream } => {
				self.command("deleteStream", 0, Amf0Value::Null, vec![Amf0Value::Number(stream)])
			}
			Op::Media {
				type_id,
				stream,
				length,
			} => self.payload(type_id, stream, vec![0x17; length]),
			Op::Ping(at) => self.message(RtmpMessage::UserControl(UserControlEvent::PingRequest(
				RtmpTimestamp::new(at),
			))),
			Op::Window(size) => self.message(RtmpMessage::WindowAcknowledgement { size }),
			Op::Bandwidth(size) => self.message(RtmpMessage::SetPeerBandwidth {
				size,
				limit_type: PeerBandwidthLimitType::Hard,
			}),
			Op::ChunkSize(size) => {
				let time = RtmpTimestamp::new(0);
				self.serializer.set_max_chunk_size(size, time).unwrap()
			}
			Op::Command(name) => self.command(name, 1, Amf0Value::Null, vec![]),
			Op::Raw { type_id, ref data } => self.payload(type_id, 1, data.clone()),
			Op::Junk(ref bytes) => bytes.clone(),
		}
	}
}

fn encode(ops: &[Op]) -> Vec<u8> {
	let mut client = Client::default();
	ops.iter().flat_map(|op| client.encode(op)).collect()
}

/// Splits `input` into reads of the lengths given, repeating them.
pub(crate) fn reads<'a>(mut input: &'a [u8], lengths: &'a [usize]) -> impl Iterator<Item = &'a [u8]> {
	let mut lengths = lengths.iter().cycle();
	std::iter::from_fn(move || {
		let (read, rest) = input.split_at(input.len().min(*lengths.next()?));
		input = rest;
		(!read.is_empty()).then_some(read)
	})
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
	let stream = prop_oneof![4 => Just(1u32), 1 => 0..3u32];
	let op = prop_oneof![
		1 => prop_oneof![9 => Just("live/"), 1 => Just("")].prop_map(|app| Op::Connect { app }),
		2 => Just(Op::CreateStream),
		2 => (stream.clone(), prop_oneof![Just("live"), Just("RECORD"), Just("append"), Just("sideways")])
			.prop_map(|(stream, mode)| Op::Publish { stream, mode }),
		2 => (stream.clone(), prop_oneof![Just(-2.0), Just(-1.0), Just(3.5)])
			.prop_map(|(stream, start)| Op::Play { stream, start }),
		1 => any::<bool>().prop_map(|publish| Op::KeylessRequest { publish }),
		1 => stream.clone().prop_map(|stream| Op::CloseStream { stream }),
		1 => prop_oneof![Just(1.0), Just(1.5), Just(2.0)].prop_map(|stream| Op::DeleteStream { stream }),
		12 => (prop_oneof![Just(8u8), Just(9), Just(15), Just(18)], stream, 0..400usize)
			.prop_map(|(type_id, stream, length)| Op::Media { type_id, stream, length }),
		2 => any::<u32>().prop_map(Op::Ping),
		1 => prop_oneof![Just(0u32), Just(1), Just(50), Just(u32::MAX)].prop_map(Op::Window),
		1 => (1..5u32).prop_map(Op::Bandwidth),
		1 => (1..200u32).prop_map(Op::ChunkSize),
		1 => prop_oneof![Just("FCPublish"), Just("releaseStream")].prop_map(Op::Command),
		1 => (prop_oneof![1..8u8, Just(17), Just(20), Just(99)], prop::collection::vec(any::<u8>(), 0..12))
			.prop_map(|(type_id, data)| Op::Raw { type_id, data }),
		1 => prop::collection::vec(any::<u8>(), 1..30).prop_map(Op::Junk),
	];
	let start = prop_oneof![
		1 => Just(vec![]),
		1 => Just(vec![Op::Connect { app: "live/" }, Op::CreateStream]),
		3 => Just(vec![
			Op::Connect { app: "live/" },
			Op::CreateStream,
			Op::Publish { stream: 1, mode: "live" },
		]),
		2 => Just(vec![
			Op::Connect { app: "live/" },
			Op::CreateStream,
			Op::Play { stream: 1, start: -2.0 },
		]),
	];
	(start, prop::collection::vec(op, 0..16)).prop_map(|(start, rest)| [start, rest].concat())
}

proptest! {
	#![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

	/// However the client's bytes split into reads, the replies, the messages, and the end come
	/// out the same and in the same order.
	#[test]
	fn any_split_reads_alike(
		ops in ops(),
		lengths in prop::collection::vec(prop_oneof![1..20usize, 1..5000usize], 1..8),
		answer in prop_oneof![
			3 => Just(Answer::Accept),
			1 => Just(Answer::Reject),
			1 => Just(Answer::Finish),
			2 => Just(Answer::Wait),
		],
	) {
		let messages = encode(&ops);
		let input = [greeting(), messages.clone()].concat();
		let whole = drive(server(), reads(&input, &[usize::MAX]), answer);
		for lengths in [&lengths[..], &[1]] {
			let split = drive(server(), reads(&input, lengths), answer);
			prop_assert_eq!(&split, &whole);
			prop_assert!(split.replies.acks.is_sorted_by(|a, b| a < b), "{:?}", split.replies.acks);
			prop_assert!(split.replies.acks.iter().all(|&ack| ack as usize <= messages.len()));
		}
	}
}

const PUBLISH: [Op; 3] = [
	Op::Connect { app: "live" },
	Op::CreateStream,
	Op::Publish {
		stream: 1,
		mode: "live",
	},
];
const PLAY: [Op; 3] = [
	Op::Connect { app: "live" },
	Op::CreateStream,
	Op::Play { stream: 1, start: -2.0 },
];

/// Runs a client up to its request, with everything sent.
fn request(client: &mut Client, ops: &[Op]) -> Request {
	let mut input = greeting();
	input.extend(ops.iter().flat_map(|op| client.encode(op)));
	let mut server = server();
	server.io().read(&input).unwrap();
	let Step::Request(mut request) = server.poll_request(NOW) else {
		panic!("no request");
	};
	flush(request.io());
	request
}

fn publish(client: &mut Client, ops: &[Op]) -> Publish {
	match request(client, ops) {
		Request::Publish(publish) => publish,
		Request::Play(_) => panic!("not a publish"),
	}
}

fn play(client: &mut Client) -> Play {
	match request(client, &PLAY) {
		Request::Play(play) => play,
		Request::Publish(_) => panic!("not a play"),
	}
}

fn player(client: &mut Client) -> Player {
	let mut player = play(client).accept(NOW).unwrap();
	assert!(!player.poll_closed(NOW).unwrap());
	flush(player.io());
	player
}

const VIDEO: Op = Op::Media {
	type_id: 9,
	stream: 1,
	length: 300,
};
const CLOSE: Op = Op::CloseStream { stream: 1 };

/// A client that publishes before its answer loses nothing and is read no further.
#[test]
fn early_media_waits_for_the_answer() {
	let mut client = Client::default();
	let data = Op::Media {
		type_id: 18,
		stream: 1,
		length: 9,
	};
	let ops = [&PUBLISH[..], &[data, VIDEO, CLOSE]].concat();
	let mut publish = publish(&mut client, &ops);
	assert!(!publish.poll_closed(NOW).unwrap());
	assert!(!publish.poll_closed(NOW).unwrap());
	assert!(!publish.io().wants_read());
	assert!(matches!(publish.io().read(&[0]), Err(Error::Unpolled)));

	let mut publisher = publish.accept(NOW).unwrap();
	let mut next = || publisher.poll_message(NOW).unwrap();
	assert!(matches!(next(), Some(Message::Data { data, .. }) if data.len() == 9));
	assert!(matches!(next(), Some(Message::Video { data, .. }) if data.len() == 300));
	assert_eq!(next(), Some(Message::End));
	assert_eq!(next(), None);
	assert!(matches!(publisher.io().read(&[0]), Err(Error::Ended)));
}

/// A request withdrawn while the driver decides can no longer be accepted, and rejecting it
/// says nothing.
#[test]
fn a_withdrawn_request_is_reported() {
	let mut client = Client::default();
	let withdraw = |client: &mut Client| {
		let mut publish = publish(client, &PUBLISH);
		assert!(!publish.poll_closed(NOW).unwrap());
		publish.io().read(&client.encode(&CLOSE)).unwrap();
		assert!(publish.poll_closed(NOW).unwrap());
		assert!(publish.poll_closed(NOW).unwrap());
		publish
	};
	assert!(matches!(withdraw(&mut client).accept(NOW), Err(Error::Closed)));
	let mut client = Client::default();
	let io = withdraw(&mut client)
		.reject("NetStream.Publish.Denied", "", NOW)
		.unwrap();
	assert_eq!(io.outgoing_len(), 0);

	let mut client = Client::default();
	let mut play = play(&mut client);
	assert!(!play.poll_closed(NOW).unwrap());
	play.io()
		.read(&client.encode(&Op::DeleteStream { stream: 1.0 }))
		.unwrap();
	assert!(play.poll_closed(NOW).unwrap());
	assert!(matches!(play.accept(NOW), Err(Error::Closed)));
}

/// A peer that asks without reading the answers stalls: at most one read's replies are held.
#[test]
fn unread_replies_stop_reading() {
	let mut client = Client::default();
	let mut publisher = publish(&mut client, &PUBLISH).accept(NOW).unwrap();
	assert_eq!(publisher.poll_message(NOW).unwrap(), None);
	flush(publisher.io());

	let ping = client.encode(&Op::Ping(1));
	publisher.io().read(&ping).unwrap();
	assert!(matches!(publisher.io().read(&ping), Err(Error::Unpolled)));
	assert_eq!(publisher.poll_message(NOW).unwrap(), None);
	let held = publisher.io().outgoing_len();
	for _ in 0..1000 {
		assert!(!publisher.io().wants_read());
		assert!(matches!(publisher.io().read(&ping), Err(Error::Unsent)));
	}
	assert_eq!(publisher.io().outgoing_len(), held);
	publisher.io().sent(held - 1);
	assert!(!publisher.io().wants_read());
	publisher.io().sent(1);
	publisher.io().read(&ping).unwrap();
}

/// Media queued for a slow viewer does not stop reading what it asks for, but a reply behind
/// that media does.
#[test]
fn queued_media_does_not_stop_reading() {
	let mut client = Client::default();
	let mut player = player(&mut client);
	for timestamp in 0..=(MAX_REPLY_BYTES / FRAME.len()) {
		player.send_video(FRAME, RtmpTimestamp::new(timestamp as u32)).unwrap();
	}
	let media = player.io().outgoing_len();
	assert!(media > MAX_REPLY_BYTES);
	player.io().read(&client.encode(&Op::Ping(1))).unwrap();
	assert!(!player.poll_closed(NOW).unwrap());
	assert!(!player.io().wants_read());
	player.io().sent(media);
	assert!(!player.io().wants_read());
	let reply = player.io().outgoing_len();
	player.send_video(FRAME, RtmpTimestamp::new(1)).unwrap();
	player.io().sent(reply);
	assert!(player.io().wants_read());
	player.io().read(&client.encode(&CLOSE)).unwrap();
	assert!(player.poll_closed(NOW).unwrap());
	let error = player.send_video(FRAME, RtmpTimestamp::new(2));
	assert!(matches!(error, Err(Error::Closed)));
}

/// A peer cannot make protocol replies grow without bound in one read.
#[test]
fn protocol_replies_are_bounded() {
	let mut client = Client::default();
	let connect = client.encode(&Op::Connect { app: "live" });
	let create = client.encode(&Op::CreateStream);
	let mut input = [connect, create].concat();
	for index in 0..5000 {
		let op = match index % 3 {
			0 => Op::CreateStream,
			1 => Op::KeylessRequest { publish: true },
			_ => Op::KeylessRequest { publish: false },
		};
		input.extend(client.encode(&op));
	}

	let mut server = greeted();
	server.io().read(&input).unwrap();
	let Step::Failed { io, error } = server.poll_request(NOW) else {
		panic!("the reply limit was not reached");
	};
	assert!(matches!(error, Error::Limit(Limit::PendingReplies)));
	assert!(io.outgoing_len() <= MAX_REPLY_BYTES);
}

/// A valid maximum-length AMF0 application name does not make connect fail serialization.
#[test]
fn maximal_connect_app_succeeds() {
	let app = "a".repeat(u16::MAX as usize);
	let mut client = Client::default();
	let object = HashMap::from([("app".to_owned(), string(&app))]);
	let connect = client.command("connect", 0, Amf0Value::Object(object), vec![]);

	let mut server = greeted();
	server.io().read(&connect).unwrap();
	let Step::Pending(mut server) = server.poll_request(NOW) else {
		panic!("the maximum-length app name failed connect");
	};
	let mut replies = Replies::default();
	replies.receive(&flush(server.io()));
	let Some((
		_,
		_,
		RtmpMessage::Amf0Command {
			additional_arguments, ..
		},
	)) = replies.messages.iter().find(
		|(_, _, message)| matches!(message, RtmpMessage::Amf0Command { command_name, .. } if command_name == "_result"),
	)
	else {
		panic!("connect result is missing: {:?}", replies.messages);
	};
	let [Amf0Value::Object(status)] = &additional_arguments[..] else {
		panic!("connect status is missing: {additional_arguments:?}");
	};
	assert_eq!(status.get("description"), Some(&string("Connection succeeded.")));
}

/// A frame too long for RTMP queues nothing and leaves the playback going.
#[test]
fn an_oversized_frame_is_refused() {
	let mut player = player(&mut Client::default());
	let error = player.send_data(vec![0; 1 << 24].into(), RtmpTimestamp::new(0));
	assert!(matches!(error, Err(Error::MessageTooLong { size: 0x100_0000 })));
	assert_eq!(player.io().outgoing_len(), 0);
	player.send_data(FRAME, RtmpTimestamp::new(0)).unwrap();
}

/// The last bytes stay to be sent, and nothing more is read.
#[test]
fn finishing_keeps_the_last_bytes() {
	let mut player = player(&mut Client::default());
	player.send_audio(FRAME, RtmpTimestamp::new(0)).unwrap();
	let queued = player.io().outgoing_len();
	let mut io = player.finish(NOW).unwrap();
	assert!(io.outgoing_len() > queued);
	assert!(!io.wants_read());
	assert!(matches!(io.read(&[0]), Err(Error::Ended)));
	flush(&mut io);
	assert_eq!(io.outgoing_len(), 0);
}

/// An error is final, and what came before it was already delivered.
#[test]
fn an_error_ends_the_connection() {
	let mut client = Client::default();
	let bad = Op::Raw {
		type_id: 20,
		data: vec![0xff],
	};
	let ops = [&PUBLISH[..], &[VIDEO, bad, VIDEO]].concat();
	let mut publisher = publish(&mut client, &ops).accept(NOW).unwrap();
	assert!(matches!(publisher.poll_message(NOW), Ok(Some(Message::Video { .. }))));
	assert!(matches!(publisher.poll_message(NOW), Err(Error::Malformed(_))));
	assert!(matches!(publisher.poll_message(NOW), Err(Error::Ended)));
	assert!(matches!(publisher.io().read(&[0]), Err(Error::Ended)));

	let mut server = server();
	server.io().read(&[4]).unwrap();
	assert!(matches!(
		server.poll_request(NOW),
		Step::Failed {
			error: Error::Version,
			..
		}
	));
}

/// The configured properties reach the client, over the built-in ones they name.
#[test]
fn connect_answers_with_the_configured_properties() {
	let mut config = Config::default();
	let properties = [
		("capsEx".to_owned(), Amf0Value::Number(2.0)),
		("capabilities".to_owned(), Amf0Value::Number(1.0)),
	];
	config.connect_properties = properties.clone().into();
	let mut server = Server::new(config, SEED);
	server.io().read(&[greeting(), encode(&PLAY[..1])].concat()).unwrap();
	let Step::Pending(mut server) = server.poll_request(NOW) else {
		panic!("the connection goes on");
	};
	let mut replies = Replies::default();
	replies.receive(&flush(server.io())[HANDSHAKE..]);
	let Some((_, _, RtmpMessage::Amf0Command { command_object, .. })) = replies.messages.last() else {
		panic!("the connect was not answered");
	};
	let mut expected = HashMap::from(properties);
	expected.insert("fmsVer".to_owned(), Amf0Value::Utf8String("FMS/3,0,1,1233".to_owned()));
	assert_eq!(command_object, &Amf0Value::Object(expected));
}

/// An object whose one property nests this many arrays. A peer reads 64 containers deep, this one included.
pub(crate) fn nested(depth: usize) -> HashMap<String, Amf0Value> {
	let value = (0..depth).fold(Amf0Value::Null, |value, _| Amf0Value::StrictArray(vec![value]));
	HashMap::from([("nested".to_owned(), value)])
}

/// Properties that no peer could read back fail the connect rather than panic.
#[test]
fn properties_nested_too_deep_fail_the_connect() {
	for (depth, fits) in [(63, true), (64, false)] {
		let config = Config {
			connect_properties: nested(depth),
		};
		let mut server = Server::new(config, SEED);
		server.io().read(&[greeting(), encode(&PLAY[..1])].concat()).unwrap();
		match server.poll_request(NOW) {
			Step::Pending(_) => assert!(fits),
			Step::Failed {
				error: Error::Amf0(Amf0SerializationError::InvalidContainer),
				..
			} => assert!(!fits),
			_ => panic!("neither answered nor refused"),
		}
	}
}

/// Each window's worth of input is acknowledged once polled.
#[test]
fn input_is_acknowledged_per_window() {
	let mut client = Client::default();
	let window = client.encode(&Op::Window(400));
	let media: Vec<_> = (0..10).map(|_| client.encode(&VIDEO)).collect();
	let mut bytes = Client::default();
	let setup: Vec<_> = PUBLISH.iter().flat_map(|op| bytes.encode(op)).collect();
	let greeting = greeting();
	// The two clients' chunk headers never meet: each message type has a chunk stream of its own.
	let reads = [&greeting[..], &window, &setup]
		.into_iter()
		.chain(media.iter().map(|m| &m[..]));
	let outcome = drive(server(), reads, Answer::Accept);

	let mut received = 0;
	let mut last = 0;
	let mut expected = Vec::new();
	for read in [&window, &setup].into_iter().chain(&media) {
		received += read.len();
		if received - last >= 400 {
			expected.push(received as u32);
			last = received;
		}
	}
	assert!(expected.len() > 3);
	assert_eq!(outcome.replies.acks, expected);
}

fn string(value: &str) -> Amf0Value {
	Amf0Value::Utf8String(value.to_owned())
}

fn status(level: &str, code: &str, description: &str) -> Amf0Value {
	let fields = [("level", level), ("code", code), ("description", description)];
	Amf0Value::Object(fields.map(|(name, value)| (name.to_owned(), string(value))).into())
}

/// What the server answers to the last of `ops`, each sent in a read of its own.
fn answer(client: &mut Client, ops: &[Vec<u8>]) -> Vec<(u32, u32, RtmpMessage)> {
	let mut server = greeted();
	let mut replies = Replies::default();
	for op in ops {
		let Step::Pending(next) = server.poll_request(NOW) else {
			panic!("the connection goes on");
		};
		server = next;
		replies.receive(&flush(server.io()));
		replies.messages.clear();
		server.io().read(op).unwrap();
	}
	client.timestamp = 0;
	let mut io = match server.poll_request(NOW) {
		Step::Pending(Server(session)) => session.io,
		Step::Request(Request::Publish(publish)) => publish.session.io,
		Step::Request(Request::Play(play)) => play.session.io,
		Step::Failed { error, .. } => panic!("{error}"),
	};
	replies.receive(&flush(&mut io));
	replies.messages
}

/// A server opens with its settings, stamped zero whatever the time.
#[test]
fn a_server_announces_its_settings() {
	let Step::Pending(mut server) = greeted().poll_request(NOW) else {
		panic!("the connection goes on");
	};
	let mut replies = Replies::default();
	replies.receive(&flush(server.io()));
	let expected = [
		RtmpMessage::SetChunkSize { size: 4096 },
		RtmpMessage::WindowAcknowledgement { size: 1_073_741_824 },
		RtmpMessage::UserControl(UserControlEvent::StreamBegin(0)),
		RtmpMessage::SetPeerBandwidth {
			size: 2_500_000,
			limit_type: PeerBandwidthLimitType::Dynamic,
		},
		RtmpMessage::command("onBWDone", 0.0, Amf0Value::Null, vec![Amf0Value::Number(8192.0)]),
	];
	assert_eq!(replies.messages, expected.map(|message| (0, 0, message)));
}

/// Each refusal says why, on the stream and for the transaction it answers.
#[test]
fn an_invalid_request_is_refused_with_its_reason() {
	const ORDER: &str = "create one stream before requesting publish or play";
	const PUBLISH: &str = "NetStream.Publish.Failed";
	const PLAY: &str = "NetStream.Play.Failed";
	let key = || string("key");
	let live = || vec![key(), string("live")];
	for (steps, name, stream, arguments, code, description) in [
		(0, "publish", 1, live(), PUBLISH, "Can't publish before connecting"),
		(0, "play", 7, vec![key()], PLAY, "Can't play before connecting"),
		(1, "publish", 1, live(), PUBLISH, ORDER),
		(1, "play", 1, vec![key()], PLAY, ORDER),
		(2, "publish", 2, live(), PUBLISH, ORDER),
		(2, "play", 1, vec![], PLAY, "Invalid play arguments"),
		(2, "play", 1, vec![Amf0Value::Null], PLAY, "Invalid play arguments"),
		(
			2,
			"publish",
			1,
			vec![],
			"NetStream.Publish.BadName",
			"Invalid publish arguments",
		),
		(
			2,
			"publish",
			1,
			vec![Amf0Value::Null, string("live")],
			"NetStream.Publish.BadName",
			"Invalid publish arguments",
		),
		(2, "publish", 1, vec![key()], PUBLISH, "Invalid publish arguments"),
		(
			2,
			"publish",
			1,
			vec![key(), string("unknown")],
			PUBLISH,
			"Invalid publish mode given",
		),
		(
			0,
			"createStream",
			0,
			vec![],
			"NetConnection.Call.Failed",
			"one stream is allowed after connect",
		),
		(
			2,
			"createStream",
			0,
			vec![],
			"NetConnection.Call.Failed",
			"one stream is allowed after connect",
		),
	] {
		let mut client = Client::default();
		let mut sent: Vec<_> = super::test::PUBLISH[..steps]
			.iter()
			.map(|op| client.encode(op))
			.collect();
		let id = f64::from(client.timestamp);
		sent.push(client.command(name, stream, Amf0Value::Null, arguments));
		let arguments = vec![status("error", code, description)];
		let error = RtmpMessage::command("_error", id, Amf0Value::Null, arguments);
		assert_eq!(
			answer(&mut client, &sent),
			[(1234, stream, error)],
			"{name} after {steps}"
		);
	}
}

/// The result of a connect echoes its transaction and object encoding, and the result of a
/// `createStream` names stream 1. Flash clients read both only on stream 0.
#[test]
fn connect_and_create_stream_are_answered() {
	let mut client = Client {
		timestamp: 5,
		..Client::default()
	};
	let properties = [("app", string("live")), ("objectEncoding", Amf0Value::Number(3.0))];
	let properties = properties.map(|(name, value)| (name.to_owned(), value));
	let connect = client.command("connect", 0, Amf0Value::Object(properties.into()), vec![]);
	let create = client.encode(&Op::CreateStream);
	let answers = answer(&mut client, std::slice::from_ref(&connect));
	let [
		(
			1234,
			0,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id: 5.0,
				command_object: Amf0Value::Object(server),
				additional_arguments,
			},
		),
	] = &answers[..]
	else {
		panic!("one result is due: {answers:?}");
	};
	assert_eq!(command_name, "_result");
	assert_eq!(server.get("capabilities"), Some(&Amf0Value::Number(31.0)));
	let [Amf0Value::Object(status)] = &additional_arguments[..] else {
		panic!("a status is due: {additional_arguments:?}");
	};
	assert_eq!(status.get("code"), Some(&string("NetConnection.Connect.Success")));
	assert_eq!(status.get("objectEncoding"), Some(&Amf0Value::Number(3.0)));

	let created = RtmpMessage::command("_result", 12.0, Amf0Value::Null, vec![Amf0Value::Number(1.0)]);
	assert_eq!(answer(&mut client, &[connect, create]), [(1234, 0, created)]);
}

fn on_status(code: &str, description: &str) -> (u32, u32, RtmpMessage) {
	let arguments = vec![status("status", code, description)];
	let message = RtmpMessage::command("onStatus", 0.0, Amf0Value::Null, arguments);
	(1234, 1, message)
}

/// A key that fills an AMF0 string still leaves every status serializable.
#[test]
fn maximal_stream_key_succeeds() {
	let key = "k".repeat(u16::MAX as usize);
	let run = |command, arguments, answer| {
		let mut client = Client::default();
		let mut input = greeting();
		input.extend(PUBLISH[..2].iter().flat_map(|op| client.encode(op)));
		input.extend(client.command(command, 1, Amf0Value::Null, arguments));
		drive(server(), std::iter::once(input.as_slice()), answer)
	};

	let publish = run("publish", vec![string(&key), string("live")], Answer::Accept);
	assert!(matches!(&publish.seen[..], [Seen::Publish(_, received, _)] if received == &key));
	assert_eq!(
		publish.replies.messages.last(),
		Some(&on_status("NetStream.Publish.Start", "Publishing started."))
	);

	let play = run("play", vec![string(&key)], Answer::Finish);
	assert!(matches!(&play.seen[..], [Seen::Play(_, received, _), Seen::Finished] if received == &key));
	assert!(
		play.replies
			.messages
			.contains(&on_status("NetStream.Play.Start", "Playback started."))
	);
	assert_eq!(
		play.replies.messages.last(),
		Some(&on_status("NetStream.Play.Complete", "Playback completed."))
	);
}

/// Accepting begins the stream, on message stream 0 as user control travels, before any status.
#[test]
fn accepting_begins_the_stream_before_its_status() {
	let begin = || (1234, 0, RtmpMessage::UserControl(UserControlEvent::StreamBegin(1)));
	let started = HashMap::from([("code".to_owned(), string("NetStream.Data.Start"))]);
	let data = |values| (1234, 1, RtmpMessage::Amf0Data { values });
	let publishing = vec![begin(), on_status("NetStream.Publish.Start", "Publishing started.")];
	let playing = vec![
		begin(),
		on_status("NetStream.Play.Reset", "Reset stream"),
		on_status("NetStream.Play.Start", "Playback started."),
		data(vec![
			string("|RtmpSampleAccess"),
			Amf0Value::Boolean(false),
			Amf0Value::Boolean(false),
		]),
		data(vec![string("onStatus"), Amf0Value::Object(started)]),
	];
	for (request, expected) in [(PUBLISH, publishing), (PLAY, playing)] {
		let input = [greeting(), encode(&request)].concat();
		let outcome = drive(server(), reads(&input, &[usize::MAX]), Answer::Accept);
		let messages = &outcome.replies.messages;
		assert_eq!(messages[messages.len() - expected.len()..], expected);
	}
}

/// A rejected request is told why on its stream, and nothing after it is read.
#[test]
fn a_rejection_is_the_last_word() {
	for (request, code) in [(PUBLISH, "NetStream.Publish.Denied"), (PLAY, "NetStream.Play.Failed")] {
		let input = [greeting(), encode(&[&request[..], &request[2..]].concat())].concat();
		let outcome = drive(server(), reads(&input, &[usize::MAX]), Answer::Reject);
		assert!(matches!(outcome.seen[..], [_, Seen::Rejected]), "{:?}", outcome.seen);
		let error = RtmpMessage::command("_error", 0.0, Amf0Value::Null, vec![status("error", code, "no")]);
		assert_eq!(outcome.replies.messages.last(), Some(&(1234, 1, error)));
	}
}

/// The request carries what the client asked for.
#[test]
fn a_request_reports_its_options() {
	let seconds = Duration::from_secs;
	let number = Amf0Value::Number;
	for (arguments, start, duration, reset) in [
		(vec![], PlayStart::LiveOrRecorded, None, false),
		(vec![number(-1.0), number(-1.0)], PlayStart::Live, None, false),
		(
			vec![number(5.0), number(25.0), Amf0Value::Boolean(true)],
			PlayStart::Recorded(seconds(5)),
			Some(seconds(25)),
			true,
		),
	] {
		let mut client = Client::default();
		let mut server = greeted();
		let mut input: Vec<_> = PLAY[..2].iter().flat_map(|op| client.encode(op)).collect();
		let arguments = [vec![string("key")], arguments].concat();
		input.extend(client.command("play", 1, Amf0Value::Null, arguments));
		server.io().read(&input).unwrap();
		let Step::Request(Request::Play(play)) = server.poll_request(NOW) else {
			panic!("no play");
		};
		assert_eq!((play.stream_key(), &play.connect().app[..]), ("key", "live"));
		let expected = PlayOptions { start, duration, reset };
		assert_eq!(play.options(), &expected);
	}
	for (mode, expected) in [
		("live", PublishMode::Live),
		("RECORD", PublishMode::Record),
		("append", PublishMode::Append),
	] {
		let ops = [&PUBLISH[..2], &[Op::Publish { stream: 1, mode }]].concat();
		assert_eq!(publish(&mut Client::default(), &ops).mode(), expected);
	}
}

/// A client that names no application, or that connects twice, ends the connection.
#[test]
fn an_invalid_connect_ends_the_connection() {
	let connect = || Op::Connect { app: "live" };
	for (ops, expected) in [
		(vec![Op::Connect { app: "" }], Error::NoAppName),
		(vec![Op::Command("connect")], Error::NoAppName),
		(vec![connect(), connect()], Error::RepeatedConnect),
	] {
		let input = [greeting(), encode(&ops)].concat();
		let outcome = drive(server(), reads(&input, &[usize::MAX]), Answer::Accept);
		assert_eq!(outcome.seen, [Seen::Error(expected.to_string())]);
	}
}

/// `closeStream` closes the stream it arrives on, whatever its arguments say, and
/// `deleteStream` needs an exact stream ID.
#[test]
fn only_an_exact_stream_is_closed() {
	let number = |value| vec![Amf0Value::Number(value)];
	for (name, stream, arguments, closes) in [
		("closeStream", 1, vec![], true),
		("closeStream", 1, number(2.0), true),
		("closeStream", 0, number(1.0), false),
		("deleteStream", 0, number(1.0), true),
		("deleteStream", 1, number(2.0), false),
		("deleteStream", 1, vec![], false),
		("deleteStream", 0, number(1.5), false),
		("deleteStream", 0, number(f64::NAN), false),
		("deleteStream", 0, number(4_294_967_297.0), false),
	] {
		let mut publisher = greeted_publisher();
		let case = format!("{name} {arguments:?} on {stream}");
		let bytes = Client::default().command(name, stream, Amf0Value::Null, arguments);
		publisher.io().read(&bytes).unwrap();
		let expected = closes.then_some(Message::End);
		assert_eq!(publisher.poll_message(NOW).unwrap(), expected, "{case}");
		assert_eq!(publisher.io().outgoing_len(), 0, "{case}");
	}
}

/// Data arrives as sent, whether or not this crate can decode it, and what means nothing here is
/// skipped. Neither ends the publish, as an undecodable command does.
#[test]
fn only_an_undecodable_command_ends_the_publish() {
	const DATE: &[u8] = &[0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
	const LONG_STRING: &[u8] = &[0x0c, 0, 0, 0, 2, b'h', b'i'];
	const TRUNCATED: &[u8] = &[0x02, 0, 9, b'x'];
	const METADATA: &[u8] = b"\x02\x00\x0aonMetaData\x05";
	let mut client = Client::default();
	let mut publisher = greeted_publisher();
	for (type_id, data, raised) in [
		(18, METADATA, true),
		(18, DATE, true),
		(18, LONG_STRING, true),
		(18, TRUNCATED, true),
		// Two AMF3 nulls, which would also decode as an AMF0 boolean.
		(15, &[1, 1], false),
		(15, METADATA, false),
		// User control event 26, which RTMP does not define.
		(4, &[0, 26, 0, 0, 0, 0], false),
		(99, &[1], false),
	] {
		let data = data.to_vec();
		let raw = Op::Raw {
			type_id,
			data: data.clone(),
		};
		publisher.io().read(&client.encode(&raw)).unwrap();
		let timestamp = RtmpTimestamp::new(client.timestamp);
		let expected = raised.then(|| Message::Data {
			data: data.into(),
			timestamp,
		});
		assert_eq!(publisher.poll_message(NOW).unwrap(), expected, "type {type_id}");
		assert_eq!(publisher.poll_message(NOW).unwrap(), None);
	}
	for type_id in [17, 20] {
		let mut publisher = greeted_publisher();
		let raw = Op::Raw {
			type_id,
			data: DATE.to_vec(),
		};
		publisher.io().read(&Client::default().encode(&raw)).unwrap();
		assert!(matches!(
			publisher.poll_message(NOW),
			Err(Error::Unsupported(Unsupported::Amf0Marker(0x0b)))
		));
	}
}

/// Control messages keep crossing a publish: a chunk size counts for the chunks behind it in the
/// same read, and a ping is echoed, stamped with the time elapsed modulo 2^32.
#[test]
fn control_messages_cross_a_publish() {
	let mut client = Client::default();
	let mut publisher = greeted_publisher();
	let media = Op::Media {
		type_id: 9,
		stream: 1,
		length: 3000,
	};
	let input = [client.encode(&Op::ChunkSize(4096)), client.encode(&media)].concat();
	// At the default chunk size the frame would take 24 headers.
	assert!(input.len() < 3000 + 40);
	publisher.io().read(&input).unwrap();
	assert!(matches!(publisher.poll_message(NOW), Ok(Some(Message::Video { data, .. })) if data.len() == 3000));

	let mut client = Client::default();
	let mut server = greeted();
	let mut replies = Replies::default();
	for (elapsed, stamp) in [(25_001, 25_001), ((1 << 32) - 1, u32::MAX), ((1 << 32) + 1, 1)] {
		server.io().read(&client.encode(&Op::Ping(5230))).unwrap();
		let Step::Pending(next) = server.poll_request(Duration::from_millis(elapsed)) else {
			panic!("the connection goes on");
		};
		server = next;
		replies.receive(&flush(server.io()));
		let pong = RtmpMessage::UserControl(UserControlEvent::PingResponse(RtmpTimestamp::new(5230)));
		assert_eq!(replies.messages.last(), Some(&(stamp, 0, pong)));
	}
}

/// A slow viewer can retain the same frame while a fast one drains it.
#[test]
fn fanout_borrows_audio_and_video_at_their_original_addresses() {
	use std::io::IoSlice;
	let video = Bytes::from(vec![0x17; 262144]);
	let audio = Bytes::from(vec![0xaf; 256]);
	let mut viewers = [player(&mut Client::default()), player(&mut Client::default())];
	for viewer in &mut viewers {
		viewer.send_video(video.clone(), RtmpTimestamp::new(1)).unwrap();
		viewer.send_audio(audio.clone(), RtmpTimestamp::new(2)).unwrap();
	}
	for viewer in &mut viewers {
		let io = viewer.io();
		for frame in [&video, &audio] {
			let mut remaining = &frame[..];
			while !remaining.is_empty() {
				let mut slices = [IoSlice::new(&[]); 2];
				assert_eq!(io.outgoing_slices(&mut slices), 2);
				let [header, payload] = slices;
				assert_eq!(payload.as_ptr(), remaining.as_ptr());
				remaining = &remaining[payload.len()..];
				io.sent(header.len() + payload.len());
			}
		}
		assert_eq!(io.outgoing_len(), 0);
	}
}

/// Two partial chunks on different CSIDs survive split reads. An abort on
/// CSID 2 cancels only the video. No encoder is involved in this fixture.
#[test]
fn control_abort_disposes_only_the_named_assembly() {
	let mut publisher = greeted_publisher();
	let mut input = vec![4, 0, 0, 1, 0, 0, 130, 9, 1, 0, 0, 0];
	input.extend([0xa1; 128]);
	input.extend([5, 0, 0, 2, 0, 0, 130, 8, 1, 0, 0, 0]);
	input.extend([0xb2; 128]);
	input.extend([2, 0, 0, 0, 0, 0, 4, 2, 0, 0, 0, 0, 0, 0, 0, 4]);
	input.extend([4, 0, 0, 3, 0, 0, 1, 9, 1, 0, 0, 0, 0xc3]);
	input.extend([0xc5, 0xb2, 0xb2]);
	let mut seen = Vec::new();
	for part in reads(&input, &[140, 139, 5, 13, 14]) {
		publisher.io().read(part).unwrap();
		while let Some(message) = publisher.poll_message(NOW).unwrap() {
			seen.push(message);
		}
		publisher.io().assert_bounded();
		assert!(publisher.io().wants_read());
	}
	assert_eq!(
		seen,
		[
			Message::Video {
				data: Bytes::from_static(&[0xc3]),
				timestamp: RtmpTimestamp::new(3)
			},
			Message::Audio {
				data: Bytes::from_static(&[0xb2; 130]),
				timestamp: RtmpTimestamp::new(2)
			},
		]
	);
}

#[test]
fn control_failure_releases_input_while_replies_are_flushed() {
	let mut publisher = greeted_publisher();
	let mut client = Client::default();
	let mut bytes = client.encode(&Op::Ping(42));
	// Leave a video unfinished before an invalid delta header on a new CSID.
	bytes.extend([4, 0, 0, 0, 0, 0, 129, 9, 1, 0, 0, 0]);
	bytes.extend([42; 128]);
	bytes.push(0x8a);
	publisher.io().read(&bytes).unwrap();
	assert!(matches!(publisher.poll_message(NOW), Err(Error::Malformed(_))));
	let io = publisher.io();
	assert_eq!(io.core.buffered(), (0, 0, 0));
	assert_eq!(io.core.input().stream_count(), 0);
	io.assert_bounded();
	assert!(!flush(io).is_empty());
	assert!(!io.wants_read());
}
