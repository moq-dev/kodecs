use super::*;
use crate::amf0;
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
use crate::handshake::{Handshake, HandshakeStep, PeerType};
use crate::messages::PeerBandwidthLimitType;
use crate::sessions::{
	PlayStartValue, ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionError, ServerSessionEvent,
	ServerSessionResult,
};
use proptest::prelude::*;
use std::collections::VecDeque;

pub(crate) const NOW: Duration = Duration::from_millis(1234);
pub(crate) const SEED: [u8; 32] = [7; 32];

/// The client's C0, C1, and C2. Nothing checks C2, so any 1536 bytes complete the handshake.
fn greeting() -> Vec<u8> {
	let (_, mut bytes) = Handshake::with_seed(PeerType::Client, 1).generate_outbound_p0_and_p1();
	bytes.extend([0; 1536]);
	bytes
}

fn server() -> Server {
	Server::new(Config::default(), SEED)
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
		self.serializer.serialize(&payload, false, false).unwrap().bytes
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
				self.serializer.set_max_chunk_size(size, time).unwrap().bytes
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

/// The server's bytes as its client decodes them.
pub(crate) struct Replies {
	decoder: ChunkDeserializer,
	/// Every message but acknowledgements, with its timestamp and stream.
	pub(crate) messages: Vec<(u32, u32, RtmpMessage)>,
	/// Acknowledgements report the bytes received, so they follow the reads.
	pub(crate) acks: Vec<u32>,
}

impl Replies {
	pub(crate) fn new() -> Self {
		Self {
			decoder: ChunkDeserializer::new(),
			messages: Vec::new(),
			acks: Vec::new(),
		}
	}

	pub(crate) fn receive(&mut self, bytes: &[u8]) {
		self.decoder.push(bytes).unwrap();
		while let Some(payload) = self.decoder.get_next_message(&[]).expect("replies decode") {
			let message = payload.decode_for_test().expect("replies decode");
			match message {
				RtmpMessage::Acknowledgement { sequence_number } => {
					self.acks.push(sequence_number);
					continue;
				}
				RtmpMessage::SetChunkSize { size } => self.decoder.set_max_chunk_size(size as usize).unwrap(),
				_ => {}
			}
			self.messages
				.push((payload.timestamp.value, payload.message_stream_id, message));
		}
	}

	/// The status codes sent.
	pub(crate) fn codes(&self) -> Vec<&str> {
		self.messages
			.iter()
			.filter_map(|(_, _, message)| match message {
				RtmpMessage::Amf0Command {
					additional_arguments, ..
				} => additional_arguments.iter().find_map(|argument| match argument {
					Amf0Value::Object(status) => match status.get("code") {
						Some(Amf0Value::Utf8String(code)) => Some(code.as_str()),
						_ => None,
					},
					_ => None,
				}),
				_ => None,
			})
			.collect()
	}
}

/// How a driver answers the request.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
	Accept,
	Reject,
	/// Accept, then send a frame and finish a playback.
	Finish,
}

/// What a driver saw besides the server's replies.
#[derive(Clone, Debug, PartialEq)]
enum Seen {
	Publish(Connect, String, PublishMode),
	Play(Connect, String, PlayOptions),
	Message(Message),
	/// A viewer stopped.
	Closed,
	Error(String),
}

/// A connection as the driver and its client saw it.
struct Outcome {
	handshake: Vec<u8>,
	replies: Replies,
	seen: Vec<Seen>,
}

pub(crate) const FRAME: Bytes = Bytes::from_static(&[0x27; 5000]);

/// Drives the new types over `reads`, answering a request at once.
fn drive<'a>(reads: impl Iterator<Item = &'a [u8]>, answer: Answer) -> Outcome {
	enum Role {
		Server(Server),
		Publisher(Publisher),
		Player(Player),
	}

	impl Role {
		fn io(&mut self) -> &mut Io {
			match self {
				Role::Server(server) => server.io(),
				Role::Publisher(publisher) => publisher.io(),
				Role::Player(player) => player.io(),
			}
		}
	}

	/// How a connection ended, with the bytes left to send.
	enum Ended {
		Sending(Vec<u8>),
		Failed(Error, Vec<u8>),
	}

	/// Polls `role` until it has nothing more.
	fn poll(mut role: Role, answer: Answer, seen: &mut Vec<Seen>) -> Result<Role, Ended> {
		loop {
			role = match role {
				Role::Server(server) => match server.poll_request(NOW) {
					Step::Failed { io, error } => return Err(Ended::Failed(error, io.outgoing().to_vec())),
					Step::Pending(server) => return Ok(Role::Server(server)),
					Step::Request(Request::Publish(publish)) => {
						let key = publish.stream_key().to_owned();
						seen.push(Seen::Publish(publish.connect().clone(), key, publish.mode()));
						if answer == Answer::Reject {
							let io = publish.reject("NetStream.Publish.Denied", "no", NOW).unwrap();
							return Err(Ended::Sending(io.outgoing().to_vec()));
						}
						Role::Publisher(publish.accept(NOW).unwrap())
					}
					Step::Request(Request::Play(play)) => {
						let key = play.stream_key().to_owned();
						seen.push(Seen::Play(play.connect().clone(), key, play.options().clone()));
						if answer == Answer::Reject {
							let io = play.reject("NetStream.Play.Failed", "no", NOW).unwrap();
							return Err(Ended::Sending(io.outgoing().to_vec()));
						}
						let mut player = play.accept(NOW).unwrap();
						if answer == Answer::Finish {
							player.send_video(FRAME, RtmpTimestamp::new(5)).unwrap();
							player.send_audio(FRAME, RtmpTimestamp::new(6)).unwrap();
							return Err(Ended::Sending(player.finish(NOW).unwrap().outgoing().to_vec()));
						}
						Role::Player(player)
					}
				},
				Role::Publisher(mut publisher) => loop {
					match publisher.poll_message(NOW) {
						Ok(None) => return Ok(Role::Publisher(publisher)),
						Ok(Some(message)) => {
							let end = message == Message::End;
							seen.push(Seen::Message(message));
							if end {
								return Err(Ended::Sending(publisher.io().outgoing().to_vec()));
							}
						}
						Err(error) => return Err(Ended::Failed(error, publisher.io().outgoing().to_vec())),
					}
				},
				Role::Player(mut player) => match player.poll_closed(NOW) {
					Ok(false) => return Ok(Role::Player(player)),
					Ok(true) => {
						seen.push(Seen::Closed);
						return Err(Ended::Sending(player.io().outgoing().to_vec()));
					}
					Err(error) => return Err(Ended::Failed(error, player.io().outgoing().to_vec())),
				},
			};
		}
	}

	let mut role = Role::Server(server());
	let mut sent = Vec::new();
	let mut seen = Vec::new();
	for read in reads {
		assert!(role.io().wants_read());
		role.io().read(read).unwrap();
		role = match poll(role, answer, &mut seen) {
			Ok(role) => role,
			Err(Ended::Sending(last)) => {
				sent.extend(last);
				break;
			}
			Err(Ended::Failed(error, last)) => {
				seen.push(Seen::Error(error.to_string()));
				sent.extend(last);
				break;
			}
		};
		let length = role.io().outgoing().len();
		sent.extend(role.io().outgoing());
		role.io().sent(length);
	}
	let chunks = sent.split_off(sent.len().min(1 + 2 * 1536));
	let mut replies = Replies::new();
	replies.receive(&chunks);
	Outcome {
		handshake: sent,
		replies,
		seen,
	}
}

/// Drives the 0.4 session over `input`, a byte per read so that its errors lose nothing and its
/// connect is accepted before anything after it.
fn drive_old(input: &[u8], answer: Answer) -> Outcome {
	let handshake = Handshake::from_seed(PeerType::Server, SEED);
	let HandshakeStep::Completed { response_bytes, .. } = handshake.process_bytes(&greeting()).unwrap() else {
		panic!("the handshake completes");
	};
	let mut outcome = Outcome {
		handshake: response_bytes,
		replies: Replies::new(),
		seen: Vec::new(),
	};
	let (session, results) = ServerSession::new(ServerSessionConfig::new()).unwrap();
	let mut session = ServerSessionAny::from(session);
	let mut connected = None;
	let mut results = VecDeque::from(results);
	let mut input = input.chunks(1);
	loop {
		while let Some(result) = results.pop_front() {
			let event = match result {
				ServerSessionResult::OutboundResponse(packet) => {
					outcome.replies.receive(&packet.bytes);
					continue;
				}
				ServerSessionResult::RaisedEvent(event) => event,
				ServerSessionResult::UnhandleableMessageReceived(_) => continue,
			};
			let mut end = false;
			let (next, emitted) = match (event, session) {
				(
					ServerSessionEvent::ConnectionRequested {
						app_name,
						tc_url,
						caps_ex,
						video_fourccs,
						audio_fourccs,
					},
					ServerSessionAny::ConnectRequested(s),
				) => {
					connected = Some(Connect {
						app: app_name,
						tc_url,
						caps_ex,
						video_fourccs,
						audio_fourccs,
						object_encoding: 0.0,
					});
					let (s, emitted) = s.accept_connect(NOW).unwrap();
					(s.into(), emitted)
				}
				(
					ServerSessionEvent::PublishStreamRequested { stream_key, mode, .. },
					ServerSessionAny::PublishRequested(s),
				) => {
					let connect = connected.clone().unwrap();
					outcome.seen.push(Seen::Publish(connect, stream_key, mode));
					if answer == Answer::Reject {
						end = true;
						let (s, emitted) = s.reject_publish("NetStream.Publish.Denied", "no", NOW).unwrap();
						(s.into(), emitted)
					} else {
						let (s, emitted) = s.accept_publish(NOW).unwrap();
						(s.into(), emitted)
					}
				}
				(
					ServerSessionEvent::PlayStreamRequested {
						stream_key,
						start_at,
						duration,
						reset,
						..
					},
					ServerSessionAny::PlayRequested(s),
				) => {
					let options = PlayOptions {
						start: match start_at {
							PlayStartValue::LiveOrRecorded => PlayStart::LiveOrRecorded,
							PlayStartValue::LiveOnly => PlayStart::Live,
							PlayStartValue::StartTimeInSeconds(at) => {
								PlayStart::Recorded(Duration::from_secs(at.into()))
							}
						},
						duration: duration.map(|seconds| Duration::from_secs(seconds.into())),
						reset,
					};
					let connect = connected.clone().unwrap();
					outcome.seen.push(Seen::Play(connect, stream_key, options));
					match answer {
						Answer::Accept => {
							let (s, emitted) = s.accept_play(NOW).unwrap();
							(s.into(), emitted)
						}
						Answer::Reject => {
							end = true;
							let (s, emitted) = s.reject_play("NetStream.Play.Failed", "no", NOW).unwrap();
							(s.into(), emitted)
						}
						Answer::Finish => {
							end = true;
							let (mut s, mut emitted) = s.accept_play(NOW).unwrap();
							let video = s.send_video_data(FRAME, RtmpTimestamp::new(5), false).unwrap();
							let audio = s.send_audio_data(FRAME, RtmpTimestamp::new(6), false).unwrap();
							let (s, done) = s.finish_playing(NOW).unwrap();
							emitted.extend([video, audio, done].map(ServerSessionResult::OutboundResponse));
							(s.into(), emitted)
						}
					}
				}
				(event, session) => {
					let seen = match event {
						ServerSessionEvent::VideoDataReceived { data, timestamp } => {
							Some(Seen::Message(Message::Video { data, timestamp }))
						}
						ServerSessionEvent::AudioDataReceived { data, timestamp } => {
							Some(Seen::Message(Message::Audio { data, timestamp }))
						}
						ServerSessionEvent::DataReceived { data, timestamp } => {
							Some(Seen::Message(Message::Data { data, timestamp }))
						}
						ServerSessionEvent::PublishStreamFinished { .. } => {
							end = true;
							Some(Seen::Message(Message::End))
						}
						ServerSessionEvent::PlayStreamFinished { .. } => {
							end = true;
							Some(Seen::Closed)
						}
						_ => None,
					};
					outcome.seen.extend(seen);
					(session, Vec::new())
				}
			};
			session = next;
			if end {
				for result in emitted {
					if let ServerSessionResult::OutboundResponse(packet) = result {
						outcome.replies.receive(&packet.bytes);
					}
				}
				return outcome;
			}
			results.extend(emitted);
		}
		let Some(read) = input.next() else {
			return outcome;
		};
		match session.handle_input(read, NOW) {
			Ok((next, emitted)) => {
				session = next;
				results = emitted.into();
			}
			Err(error) => {
				let error = match error {
					ServerSessionError::RepeatedConnect => Error::RepeatedConnect,
					ServerSessionError::NoAppNameForConnectionRequest => Error::NoAppName,
					ServerSessionError::Codec(error) => error.into(),
				};
				outcome.seen.push(Seen::Error(error.to_string()));
				return outcome;
			}
		}
	}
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

	/// However the client's bytes split into reads, the replies, the messages, and a final error
	/// come out in the same order, as the 0.4 session gives them when it reads byte by byte.
	#[test]
	fn any_split_matches_the_old_session(
		ops in ops(),
		lengths in prop::collection::vec(prop_oneof![1..20usize, 1..5000usize], 1..8),
		answer in prop_oneof![4 => Just(Answer::Accept), 1 => Just(Answer::Reject), 1 => Just(Answer::Finish)],
	) {
		let messages = encode(&ops);
		let input = [greeting(), messages.clone()].concat();
		let old = drive_old(&messages, answer);
		for lengths in [&lengths[..], &[usize::MAX]] {
			let new = drive(reads(&input, lengths), answer);
			prop_assert_eq!(&new.seen, &old.seen);
			prop_assert!(old.handshake == new.handshake);
			prop_assert_eq!(&new.replies.messages, &old.replies.messages);
			prop_assert!(new.replies.acks.is_sorted_by(|a, b| a < b), "{:?}", new.replies.acks);
			prop_assert!(new.replies.acks.iter().all(|&ack| ack as usize <= messages.len()));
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

/// Drops what is queued, returning it.
pub(crate) fn flush(io: &mut Io) -> Vec<u8> {
	let bytes = io.outgoing().to_vec();
	io.sent(bytes.len());
	bytes
}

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
	assert!(io.outgoing().is_empty());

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
	let held = publisher.io().outgoing().len();
	for _ in 0..1000 {
		assert!(!publisher.io().wants_read());
		assert!(matches!(publisher.io().read(&ping), Err(Error::Unsent)));
	}
	assert_eq!(publisher.io().outgoing().len(), held);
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
	player.send_video(FRAME, RtmpTimestamp::new(0)).unwrap();
	let media = player.io().outgoing().len();
	player.io().read(&client.encode(&Op::Ping(1))).unwrap();
	assert!(!player.poll_closed(NOW).unwrap());
	assert!(!player.io().wants_read());
	player.io().sent(media);
	assert!(!player.io().wants_read());
	let reply = player.io().outgoing().len();
	player.send_video(FRAME, RtmpTimestamp::new(1)).unwrap();
	player.io().sent(reply);
	assert!(player.io().wants_read());
	player.io().read(&client.encode(&CLOSE)).unwrap();
	assert!(player.poll_closed(NOW).unwrap());
	let error = player.send_video(FRAME, RtmpTimestamp::new(2));
	assert!(matches!(error, Err(Error::Closed)));
}

/// A frame too long for RTMP queues nothing and leaves the playback going.
#[test]
fn an_oversized_frame_is_refused() {
	let mut player = player(&mut Client::default());
	let error = player.send_data(vec![0; 1 << 24].into(), RtmpTimestamp::new(0));
	assert!(matches!(error, Err(Error::MessageTooLong { size: 0x100_0000 })));
	assert!(player.io().outgoing().is_empty());
	player.send_data(FRAME, RtmpTimestamp::new(0)).unwrap();
}

/// The last bytes stay to be sent, and nothing more is read.
#[test]
fn finishing_keeps_the_last_bytes() {
	let mut player = player(&mut Client::default());
	player.send_audio(FRAME, RtmpTimestamp::new(0)).unwrap();
	let queued = player.io().outgoing().len();
	let mut io = player.finish(NOW).unwrap();
	assert!(io.outgoing().len() > queued);
	assert!(!io.wants_read());
	assert!(matches!(io.read(&[0]), Err(Error::Ended)));
	flush(&mut io);
	assert!(io.outgoing().is_empty());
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
	let mut replies = Replies::new();
	replies.receive(&flush(server.io())[1 + 2 * 1536..]);
	assert_eq!(replies.codes(), ["NetConnection.Connect.Success"]);
	let Some((_, _, RtmpMessage::Amf0Command { command_object, .. })) = replies.messages.last() else {
		panic!("the connect was not answered");
	};
	let mut expected = HashMap::from(properties);
	expected.insert("fmsVer".to_owned(), Amf0Value::Utf8String("FMS/3,0,1,1233".to_owned()));
	assert_eq!(command_object, &Amf0Value::Object(expected));
}

/// Each window's worth of input is acknowledged once polled, as the 0.4 session did.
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
	let outcome = drive(reads, Answer::Accept);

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
