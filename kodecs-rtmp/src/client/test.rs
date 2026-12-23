use super::*;
use crate::Server;
use crate::amf0;
use crate::chunk_io::ChunkSerializer;
use crate::handshake::{Handshake, HandshakeInProgress, HandshakeStep, PeerType};
use crate::messages::{PeerBandwidthLimitType, UserControlEvent};
use crate::server::test::{FRAME, NOW, Replies, SEED, flush, reads};
use crate::server::{self, PlayOptions, PlayStart, Request};
use crate::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionError, ClientSessionEvent, ClientSessionResult,
	FourCcSupport, PublishMode,
};
use proptest::prelude::*;

/// The length of a side's whole handshake: its version byte and two packets.
const HANDSHAKE: usize = 1 + 2 * 1536;
const URL: &str = "rtmp://localhost/live";

/// The server's S0, S1, and S2. Nothing checks S2, so any 1536 bytes complete the handshake.
fn greeting() -> Vec<u8> {
	let (_, mut bytes) = Handshake::with_seed(PeerType::Server, 1).generate_outbound_p0_and_p1();
	bytes.extend([0; 1536]);
	bytes
}

fn config() -> Config {
	Config {
		tc_url: Some(URL.to_owned()),
		..Config::default()
	}
}

/// One thing a server sends.
#[derive(Clone, Debug)]
enum Op {
	/// `_result`, whose command object advertises codecs and whose argument names a stream.
	Result {
		id: f64,
		stream: Option<f64>,
	},
	/// `_error` on the stream.
	Error {
		id: f64,
		code: &'static str,
	},
	Status {
		stream: u32,
		level: &'static str,
		code: &'static str,
	},
	/// The `onStatus` that accepts the request.
	Start,
	/// An `onStatus` without a code.
	Codeless,
	/// The `onPlayStatus` data that completes a playback.
	PlayStatus {
		stream: u32,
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

const DESCRIPTION: &str = "why";

fn string(value: &str) -> Amf0Value {
	Amf0Value::Utf8String(value.into())
}

fn object(properties: &[(&str, Amf0Value)]) -> Amf0Value {
	let owned = properties
		.iter()
		.map(|(name, value)| ((*name).to_owned(), value.clone()));
	Amf0Value::Object(owned.collect())
}

fn status(level: &str, code: &str) -> Amf0Value {
	object(&[
		("level", string(level)),
		("code", string(code)),
		("description", string(DESCRIPTION)),
	])
}

/// Encodes what a server sends, each message in full chunk headers so that skipping one leaves
/// the next readable.
#[derive(Default)]
struct Peer {
	serializer: ChunkSerializer,
	timestamp: u32,
}

impl Peer {
	fn payload(&mut self, type_id: u8, stream: u32, data: Vec<u8>) -> Vec<u8> {
		self.timestamp += 7;
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(self.timestamp),
			type_id,
			message_stream_id: stream,
			data: data.into(),
		};
		self.serializer.serialize(&payload, true, false).unwrap().bytes
	}

	fn message(&mut self, message: RtmpMessage, stream: u32) -> Vec<u8> {
		let payload = message.into_message_payload(RtmpTimestamp::new(0), stream).unwrap();
		self.payload(payload.type_id, stream, payload.data.into())
	}

	fn encode(&mut self, op: &Op, request: Command) -> Vec<u8> {
		let on_status = |argument| RtmpMessage::command("onStatus", 0.0, Amf0Value::Null, vec![argument]);
		match *op {
			Op::Result { id, stream } => {
				let connected = object(&[
					("capsEx", Amf0Value::Number(3.0)),
					("fourCcList", string("av01")),
					("audioFourCcInfoMap", object(&[("Opus", Amf0Value::Number(4.0))])),
				]);
				let stream = stream.map(Amf0Value::Number).into_iter().collect();
				self.message(RtmpMessage::command("_result", id, connected, stream), 0)
			}
			Op::Error { id, code } => {
				let arguments = vec![status("error", code)];
				self.message(RtmpMessage::command("_error", id, Amf0Value::Null, arguments), 1)
			}
			Op::Status { stream, level, code } => self.message(on_status(status(level, code)), stream),
			Op::Start => self.message(on_status(status("status", session::start_code(request).unwrap())), 1),
			Op::Codeless => self.message(on_status(object(&[("level", string("status"))])), 1),
			Op::PlayStatus { stream } => {
				let values = vec![string("onPlayStatus"), status("status", "NetStream.Play.Complete")];
				self.message(RtmpMessage::Amf0Data { values }, stream)
			}
			Op::Media {
				type_id,
				stream,
				length,
			} => self.payload(type_id, stream, vec![0x17; length]),
			Op::Ping(at) => self.message(
				RtmpMessage::UserControl(UserControlEvent::PingRequest(RtmpTimestamp::new(at))),
				0,
			),
			Op::Window(size) => self.message(RtmpMessage::WindowAcknowledgement { size }, 0),
			Op::Bandwidth(size) => {
				let limit_type = PeerBandwidthLimitType::Hard;
				self.message(RtmpMessage::SetPeerBandwidth { size, limit_type }, 0)
			}
			Op::ChunkSize(size) => {
				let time = RtmpTimestamp::new(0);
				self.serializer.set_max_chunk_size(size, time).unwrap().bytes
			}
			Op::Command(name) => self.message(RtmpMessage::command(name, 0.0, Amf0Value::Null, vec![]), 0),
			Op::Raw { type_id, ref data } => self.payload(type_id, 1, data.clone()),
			Op::Junk(ref bytes) => bytes.clone(),
		}
	}

	fn encode_all(&mut self, ops: &[Op], request: Command) -> Vec<u8> {
		ops.iter().flat_map(|op| self.encode(op, request)).collect()
	}
}

/// What a driver saw besides the client's own bytes. A driver stops at a refusal, an error, or
/// the end.
#[derive(Clone, Debug, PartialEq)]
enum Seen {
	Ready(Connected),
	Refused(Refusal),
	Message(Message),
	Error(String),
}

impl Seen {
	fn is_last(&self) -> bool {
		match self {
			Self::Ready(_) => false,
			Self::Message(message) => *message == Message::End,
			Self::Refused(_) | Self::Error(_) => true,
		}
	}
}

struct Outcome {
	handshake: Vec<u8>,
	replies: Replies,
	seen: Vec<Seen>,
}

/// A role under test, polled alike.
trait Driven: Role {
	fn io(&mut self) -> &mut Io;
	fn connected(&self) -> &Connected;
	fn poll(&mut self) -> Result<Option<Message>, Error>;
}

impl Driven for Publisher {
	fn io(&mut self) -> &mut Io {
		self.io()
	}

	fn connected(&self) -> &Connected {
		self.connected()
	}

	fn poll(&mut self) -> Result<Option<Message>, Error> {
		Ok(self.poll_status(NOW)?.map(Message::Status))
	}
}

impl Driven for Player {
	fn io(&mut self) -> &mut Io {
		self.io()
	}

	fn connected(&self) -> &Connected {
		self.connected()
	}

	fn poll(&mut self) -> Result<Option<Message>, Error> {
		self.poll_message(NOW)
	}
}

/// Drives a client over `reads`.
fn drive<'a, R: Driven>(mut client: Client<R>, reads: impl Iterator<Item = &'a [u8]>) -> Outcome {
	enum State<R> {
		Client(Box<Client<R>>),
		Role(R),
	}

	let mut sent = flush(client.io());
	let mut seen = Vec::new();
	let mut state = State::Client(Box::new(client));
	'reads: for read in reads {
		match &mut state {
			State::Client(client) => client.io().read(read).unwrap(),
			State::Role(role) => role.io().read(read).unwrap(),
		}
		if let State::Client(client) = state {
			state = match client.poll_ready(NOW) {
				Step::Pending(client) => State::Client(Box::new(client)),
				Step::Ready(role) => {
					seen.push(Seen::Ready(role.connected().clone()));
					State::Role(role)
				}
				Step::Refused { mut io, refusal } => {
					seen.push(Seen::Refused(refusal));
					sent.extend(flush(&mut io));
					assert!(matches!(io.read(&[0]), Err(Error::Ended)));
					break;
				}
				Step::Failed { mut io, error } => {
					seen.push(Seen::Error(error.to_string()));
					sent.extend(flush(&mut io));
					assert!(matches!(io.read(&[0]), Err(Error::Ended)));
					break;
				}
			};
		}
		let io = match &mut state {
			State::Client(client) => client.io(),
			State::Role(role) => {
				loop {
					match role.poll() {
						Ok(None) => break,
						Ok(Some(message)) => seen.push(Seen::Message(message)),
						Err(error) => seen.push(Seen::Error(error.to_string())),
					}
					if seen.last().is_some_and(Seen::is_last) {
						sent.extend(flush(role.io()));
						break 'reads;
					}
				}
				role.io()
			}
		};
		sent.extend(flush(io));
	}
	let chunks = sent.split_off(sent.len().min(HANDSHAKE));
	let mut replies = Replies::new();
	replies.receive(&chunks);
	Outcome {
		handshake: sent,
		replies,
		seen,
	}
}

fn drive_request<'a>(request: Command, reads: impl Iterator<Item = &'a [u8]>) -> Outcome {
	match request {
		Command::Publish => drive(Client::publish(config(), "live", "key", SEED), reads),
		_ => drive(Client::play(config(), "live", "key", SEED), reads),
	}
}

/// Drives the 0.4 session over `ops`, a byte per read so that its errors lose nothing, failing
/// on the statuses moq-rtmp fails on. It skips what the 0.4 session answered with an error
/// but the client ignores: media with no stream to play it on, and an early start. Junk after
/// one it skipped means something else to it, so it takes that off `ops`.
fn drive_old(ops: &mut Vec<Op>, request: Command) -> Outcome {
	let (handshake, mut sent) = Handshake::from_seed(PeerType::Client, SEED).generate_outbound_p0_and_p1();
	let step = HandshakeInProgress::WaitingForP0(handshake).process_bytes(&greeting());
	let HandshakeStep::Completed { response_bytes, .. } = step.unwrap() else {
		panic!("the handshake completes");
	};
	sent.extend(response_bytes);
	let mut outcome = Outcome {
		handshake: sent,
		replies: Replies::new(),
		seen: Vec::new(),
	};
	let send = |outcome: &mut Outcome, result: ClientSessionResult| match result {
		ClientSessionResult::OutboundResponse(packet) => outcome.replies.receive(&packet.bytes),
		result => panic!("a request returned {result:?}"),
	};
	let mut session = ClientSession::new(ClientSessionConfig {
		tc_url: Some(URL.to_owned()),
		..ClientSessionConfig::new()
	});
	let connect = session.request_connection("live".into(), NOW).unwrap();
	send(&mut outcome, connect);
	let mut session = ClientSessionAny::from(session);
	let mut connected = Connected::default();
	let mut ready = false;
	let mut peer = Peer::default();
	let mut skipping = false;
	for (index, op) in ops.iter().enumerate() {
		if skipping && matches!(op, Op::Junk(_)) {
			ops.truncate(index);
			return outcome;
		}
		let bytes = peer.encode(op, request);
		let awaiting = match session {
			ClientSessionAny::Disconnected(_) => Command::Connect,
			ClientSessionAny::Connected(_) => Command::CreateStream,
			_ => request,
		};
		let streaming = matches!(
			session,
			ClientSessionAny::PlayRequested(_) | ClientSessionAny::Playing(_)
		);
		let skipped = match op {
			Op::Media { .. } | Op::PlayStatus { .. } => !streaming,
			Op::Start => awaiting != request,
			_ => false,
		};
		if skipped {
			skipping = true;
			continue;
		}
		let refusal = |ready: bool, code: String, description: String| match ready {
			true => Seen::Error(Error::Status { code, description }.to_string()),
			false => Seen::Refused(Refusal {
				command: awaiting,
				code,
				description,
			}),
		};
		for byte in bytes.chunks(1) {
			let (next, results) = match session.handle_input(byte, NOW) {
				Ok(handled) => handled,
				Err(error) => {
					let error = match error {
						ClientSessionError::Codec(error) => error.into(),
						ClientSessionError::CreateStreamResponseHadNoStreamNumber => Error::NoStreamId,
						ClientSessionError::InvalidOnStatusArguments => Error::NoStatusCode,
						error => panic!("{op:?}: {error}"),
					};
					outcome.seen.push(Seen::Error(error.to_string()));
					return outcome;
				}
			};
			session = next;
			for result in results {
				use ClientSessionEvent as Event;
				let event = match result {
					ClientSessionResult::OutboundResponse(packet) => {
						outcome.replies.receive(&packet.bytes);
						continue;
					}
					ClientSessionResult::RaisedEvent(event) => event,
					ClientSessionResult::UnhandleableMessageReceived(_) => continue,
				};
				let message = match event {
					Event::ConnectionRequestAccepted {
						caps_ex,
						video_fourccs,
						audio_fourccs,
					} => {
						connected = Connected {
							caps_ex,
							video_fourccs,
							audio_fourccs,
						};
						continue;
					}
					Event::ConnectionRequestRejected { code, description }
					| Event::PublishRequestRejected { code, description }
					| Event::PlaybackRequestRejected { code, description } => {
						outcome.seen.push(refusal(ready, code, description));
						return outcome;
					}
					Event::PublishRequestAccepted | Event::PlaybackRequestAccepted => {
						if !ready {
							outcome.seen.push(Seen::Ready(connected.clone()));
							ready = true;
						}
						continue;
					}
					Event::PlaybackFinished => Message::End,
					Event::UnhandleableOnStatusCode { code, error } => {
						let description = DESCRIPTION.to_owned();
						if error || code.contains("Denied") {
							outcome.seen.push(refusal(ready, code, description));
							return outcome;
						}
						// The 0.4 session reports a completion only once playback started.
						let on_stream = matches!(op, Op::Status { stream: 1, .. });
						match code == "NetStream.Play.Complete" {
							true if streaming && on_stream => Message::End,
							false if ready => Message::Status(Status { code, description }),
							_ => continue,
						}
					}
					// It reports a failure of a request it made no transaction for only by its ID.
					Event::UnknownTransactionResultReceived { transaction_id: 0.0 } => match op {
						Op::Error { code, .. } if ready => {
							outcome
								.seen
								.push(refusal(ready, (*code).to_owned(), DESCRIPTION.to_owned()));
							return outcome;
						}
						_ => continue,
					},
					Event::VideoDataReceived { data, timestamp } => Message::Video { data, timestamp },
					Event::AudioDataReceived { data, timestamp } => Message::Audio { data, timestamp },
					Event::UnhandleableAmf0Data {} => match *op {
						Op::PlayStatus { stream: 1 } => Message::End,
						Op::Media {
							type_id: 18,
							stream: 1,
							length,
						} => Message::Data {
							data: vec![0x17; length].into(),
							timestamp: RtmpTimestamp::new(peer.timestamp),
						},
						_ => continue,
					},
					_ => continue,
				};
				if !ready {
					outcome.seen.push(Seen::Ready(connected.clone()));
					ready = true;
				}
				outcome.seen.push(Seen::Message(message));
				if outcome.seen.last().is_some_and(Seen::is_last) {
					return outcome;
				}
			}
			if let ClientSessionAny::Connected(s) = &mut session
				&& awaiting == Command::Connect
			{
				let requested = match request {
					Command::Publish => s.request_publishing("key".into(), PublishMode::Live, NOW),
					_ => s.request_playback("key".into(), NOW),
				};
				send(&mut outcome, requested.unwrap());
			}
		}
	}
	outcome
}

const RESULTS: [Op; 2] = [
	Op::Result { id: 1.0, stream: None },
	Op::Result {
		id: 2.0,
		stream: Some(1.0),
	},
];

fn ops() -> impl Strategy<Value = Vec<Op>> {
	let stream = prop_oneof![5 => Just(1u32), 1 => 0..3u32];
	let id = prop_oneof![Just(0.0), Just(1.0), Just(2.0), Just(2.5)];
	let failure = prop_oneof![Just("NetStream.Failed"), Just("")];
	let code = prop_oneof![
		Just("NetStream.Play.Reset"),
		Just("NetStream.Play.Stop"),
		Just("NetStream.Play.Complete"),
		Just("NetStream.Publish.Denied"),
	];
	let level = prop_oneof![5 => Just("status"), 1 => Just("error")];
	let media = prop_oneof![Just(8u8), Just(9), Just(15), Just(18)];
	let op = prop_oneof![
		2 => (id.clone(), prop_oneof![Just(None), Just(Some(1.0)), Just(Some(1.5))])
			.prop_map(|(id, stream)| Op::Result { id, stream }),
		1 => (id, failure).prop_map(|(id, code)| Op::Error { id, code }),
		4 => (stream.clone(), level, code).prop_map(|(stream, level, code)| Op::Status { stream, level, code }),
		2 => Just(Op::Start),
		1 => Just(Op::Codeless),
		1 => stream.clone().prop_map(|stream| Op::PlayStatus { stream }),
		12 => (media, stream, 0..400usize)
			.prop_map(|(type_id, stream, length)| Op::Media { type_id, stream, length }),
		2 => any::<u32>().prop_map(Op::Ping),
		1 => prop_oneof![Just(0u32), Just(1), Just(50), Just(u32::MAX)].prop_map(Op::Window),
		1 => (1..5u32).prop_map(Op::Bandwidth),
		1 => (1..200u32).prop_map(Op::ChunkSize),
		1 => prop_oneof![Just("onBWDone"), Just("onFCPublish")].prop_map(Op::Command),
		1 => (prop_oneof![2..8u8, Just(17), Just(20), Just(99)], prop::collection::vec(any::<u8>(), 0..12))
			.prop_map(|(type_id, data)| Op::Raw { type_id, data }),
	];
	let junk = prop::option::weighted(0.2, prop::collection::vec(any::<u8>(), 1..30).prop_map(Op::Junk));
	let start = prop_oneof![
		1 => Just(vec![]),
		1 => Just(RESULTS[..1].to_vec()),
		2 => Just(RESULTS.to_vec()),
		1 => Just([&[Op::Bandwidth(9)], &RESULTS[..]].concat()),
		4 => Just([&RESULTS[..], &[Op::Start]].concat()),
	];
	// Junk goes last, as skipping what follows would change what it means. So would a chunk size
	// the encoder does not know of, so no raw message is of type 1.
	(start, prop::collection::vec(op, 0..16), junk)
		.prop_map(|(start, rest, junk)| start.into_iter().chain(rest).chain(junk).collect())
}

fn request() -> impl Strategy<Value = Command> {
	prop_oneof![Just(Command::Publish), Just(Command::Play)]
}

fn lengths() -> impl Strategy<Value = Vec<usize>> {
	prop::collection::vec(prop_oneof![1..20usize, 1..5000usize], 1..8)
}

proptest! {
	#![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

	/// However the server's bytes split into reads, the client's own bytes, the messages, and the
	/// refusal or error come out in the same order, as the 0.4 session gives them when it reads
	/// byte by byte.
	#[test]
	fn any_split_matches_the_old_session(mut ops in ops(), lengths in lengths(), request in request()) {
		let old = drive_old(&mut ops, request);
		let input = [greeting(), Peer::default().encode_all(&ops, request)].concat();
		for lengths in [&lengths[..], &[usize::MAX]] {
			let new = drive_request(request, reads(&input, lengths));
			prop_assert_eq!(&new.seen, &old.seen);
			prop_assert!(old.handshake == new.handshake);
			prop_assert_eq!(&new.replies.messages, &old.replies.messages);
			prop_assert!(new.replies.acks.is_sorted_by(|a, b| a < b), "{:?}", new.replies.acks);
			prop_assert!(new.replies.acks.iter().all(|&ack| ack as usize <= input.len() - HANDSHAKE));
		}
	}

	/// A client publishes to and plays from this crate's server, however the bytes both ways
	/// split, and learns why the server refuses.
	#[test]
	fn any_split_reaches_our_server(
		media in prop::collection::vec((prop_oneof![Just(8u8), Just(9), Just(18)], 0..9000usize, any::<u32>()), 0..8),
		lengths in lengths(),
	) {
		let media: Vec<_> = media.into_iter().map(message).collect();
		let ended = [&media[..], &[Message::End]].concat();
		prop_assert_eq!(&publish_to_server(&media, Wire::new(&lengths)), &ended);
		prop_assert_eq!(&play_from_server(&media, Wire::new(&lengths)), &ended);
		for request in [Command::Publish, Command::Play] {
			let expected = Refusal {
				command: request,
				code: "NetStream.Failed".to_owned(),
				description: DESCRIPTION.to_owned(),
			};
			prop_assert_eq!(refused_by_server(request, Wire::new(&lengths)), expected);
		}
	}
}

fn message((type_id, length, timestamp): (u8, usize, u32)) -> Message {
	let data = Bytes::from(vec![0x17; length]);
	let timestamp = RtmpTimestamp::new(timestamp);
	match type_id {
		8 => Message::Audio { data, timestamp },
		9 => Message::Video { data, timestamp },
		_ => Message::Data { data, timestamp },
	}
}

/// The bytes between a client and a server, moved in pieces of the lengths given, repeating them.
struct Wire<'a> {
	lengths: std::iter::Cycle<std::slice::Iter<'a, usize>>,
	up: Vec<u8>,
	down: Vec<u8>,
}

impl<'a> Wire<'a> {
	fn new(lengths: &'a [usize]) -> Self {
		Self {
			lengths: lengths.iter().cycle(),
			up: Vec::new(),
			down: Vec::new(),
		}
	}

	/// Sends what both ends hold and delivers a piece each way, panicking once neither end will
	/// ever read again.
	fn exchange(&mut self, client: &mut Io, server: &mut Io) {
		self.up.extend(flush(client));
		self.down.extend(flush(server));
		let mut moved = false;
		for (io, bytes) in [(server, &mut self.up), (client, &mut self.down)] {
			let length = bytes.len().min(*self.lengths.next().unwrap());
			if length > 0 && io.wants_read() {
				io.read(&bytes[..length]).unwrap();
				bytes.drain(..length);
				moved = true;
			}
		}
		assert!(moved, "both ends wait");
	}

	/// Runs `client` until its request reaches our server.
	fn request<R: Role>(&mut self, mut client: Client<R>) -> (Client<R>, Request) {
		let mut server = Server::new(server::Config::default(), [8; 32]);
		loop {
			client = pending(client.poll_ready(NOW));
			server = match server.poll_request(NOW) {
				server::Step::Pending(server) => server,
				server::Step::Request(request) => {
					assert_eq!((&request.connect().app[..], request.stream_key()), ("live", "key"));
					assert_eq!(request.connect().tc_url.as_deref(), Some(URL));
					return (client, request);
				}
				server::Step::Failed { error, .. } => panic!("{error}"),
			};
			self.exchange(client.io(), server.io());
		}
	}

	/// Runs `client` until it reads the answer on the server's `io`.
	fn answer<R: Role>(&mut self, mut client: Client<R>, io: &mut Io) -> Step<R> {
		loop {
			client = match client.poll_ready(NOW) {
				Step::Pending(client) => client,
				step => return step,
			};
			self.exchange(client.io(), io);
		}
	}
}

fn pending<R>(step: Step<R>) -> Client<R> {
	match step {
		Step::Pending(client) => client,
		Step::Ready(_) => panic!("ready already"),
		Step::Refused { refusal, .. } => panic!("{refusal}"),
		Step::Failed { error, .. } => panic!("{error}"),
	}
}

fn ready<R>(step: Step<R>) -> R {
	match step {
		Step::Ready(role) => role,
		step => {
			pending(step);
			panic!("not ready")
		}
	}
}

/// Publishes `media` to our server, returning what it received.
fn publish_to_server(media: &[Message], mut wire: Wire<'_>) -> Vec<Message> {
	let client = Client::publish(config(), "live", "key", SEED);
	let (client, Request::Publish(publish)) = wire.request(client) else {
		panic!("not a publish");
	};
	assert_eq!(publish.mode(), PublishMode::Live);
	let mut server = publish.accept(NOW).unwrap();
	let mut publisher = ready(wire.answer(client, server.io()));
	for message in media.iter().cloned() {
		match message {
			Message::Video { data, timestamp } => publisher.send_video(data, timestamp),
			Message::Audio { data, timestamp } => publisher.send_audio(data, timestamp),
			Message::Data { data, timestamp } => publisher.send_data(data, timestamp),
			message => panic!("sending {message:?}"),
		}
		.unwrap();
	}
	let mut io = publisher.finish(NOW).unwrap();
	let mut received = Vec::new();
	loop {
		while let Some(message) = server.poll_message(NOW).unwrap() {
			received.push(match message {
				server::Message::Video { data, timestamp } => Message::Video { data, timestamp },
				server::Message::Audio { data, timestamp } => Message::Audio { data, timestamp },
				server::Message::Data { data, timestamp } => Message::Data { data, timestamp },
				server::Message::End => {
					received.push(Message::End);
					return received;
				}
			});
		}
		wire.exchange(&mut io, server.io());
	}
}

/// Plays `media` from our server, returning what the client received.
fn play_from_server(media: &[Message], mut wire: Wire<'_>) -> Vec<Message> {
	let client = Client::play(config(), "live", "key", SEED);
	let (client, Request::Play(play)) = wire.request(client) else {
		panic!("not a play");
	};
	let options = PlayOptions {
		start: PlayStart::LiveOrRecorded,
		duration: None,
		reset: false,
	};
	assert_eq!(play.options(), &options);
	let mut server = play.accept(NOW).unwrap();
	for message in media.iter().cloned() {
		match message {
			Message::Video { data, timestamp } => server.send_video(data, timestamp),
			Message::Audio { data, timestamp } => server.send_audio(data, timestamp),
			Message::Data { data, timestamp } => server.send_data(data, timestamp),
			message => panic!("sending {message:?}"),
		}
		.unwrap();
	}
	let mut io = server.finish(NOW).unwrap();
	let mut player = ready(wire.answer(client, &mut io));
	let mut received = Vec::new();
	loop {
		while let Some(message) = player.poll_message(NOW).unwrap() {
			let end = message == Message::End;
			// Our server opens a playback with data of its own.
			let setup = received.is_empty()
				&& matches!(&message, Message::Data { data, .. } if amf0::Values::decode(data).is_ok_and(|v| !v.is_empty()));
			if !setup {
				received.push(message);
			}
			if end {
				return received;
			}
		}
		wire.exchange(player.io(), &mut io);
	}
}

fn refused_by_server(request: Command, mut wire: Wire<'_>) -> Refusal {
	fn refuse<R: Role>(wire: &mut Wire<'_>, client: Client<R>) -> Refusal {
		let (client, request) = wire.request(client);
		let mut io = match request {
			Request::Publish(publish) => publish.reject("NetStream.Failed", DESCRIPTION, NOW),
			Request::Play(play) => play.reject("NetStream.Failed", DESCRIPTION, NOW),
		}
		.unwrap();
		match wire.answer(client, &mut io) {
			Step::Refused { refusal, .. } => refusal,
			step => {
				ready(step);
				panic!("accepted")
			}
		}
	}
	match request {
		Command::Publish => refuse(&mut wire, Client::publish(config(), "live", "key", SEED)),
		_ => refuse(&mut wire, Client::play(config(), "live", "key", SEED)),
	}
}

/// Splitting the server's bytes at any one point changes nothing.
#[test]
fn every_split_point_plays_alike() {
	let media = |length| Op::Media {
		type_id: 9,
		stream: 1,
		length,
	};
	let ops = [
		&RESULTS[..],
		&[
			Op::Start,
			media(300),
			Op::Ping(7),
			media(20),
			Op::PlayStatus { stream: 1 },
		],
	]
	.concat();
	let input = [greeting(), Peer::default().encode_all(&ops, Command::Play)].concat();
	let whole = drive_request(Command::Play, std::iter::once(&input[..]));
	assert_eq!(whole.seen.len(), 4);
	assert_eq!(whole.seen.last(), Some(&Seen::Message(Message::End)));
	for at in 1..input.len() {
		let (first, second) = input.split_at(at);
		let split = drive_request(Command::Play, [first, second].into_iter());
		assert_eq!(split.seen, whole.seen, "split at {at}");
		assert_eq!(split.replies.messages, whole.replies.messages, "split at {at}");
	}
}

/// What the client sees of `ops`, sent in one read after the server's greeting.
fn see(request: Command, ops: &[Op]) -> Outcome {
	let input = [greeting(), Peer::default().encode_all(ops, request)].concat();
	drive_request(request, std::iter::once(&input[..]))
}

/// A refusal names the command it answers, wherever in the opening it comes and however the
/// server words it.
#[test]
fn a_refusal_names_what_was_refused() {
	let code = "NetStream.Publish.Denied";
	let status = |level| Op::Status { stream: 1, level, code };
	for (answered, id, command) in [
		(0, 1.0, Command::Connect),
		(1, 2.0, Command::CreateStream),
		(2, 0.0, Command::Publish),
	] {
		for refusal in [Op::Error { id, code }, status("error"), status("status")] {
			let ops = [&RESULTS[..answered], &[refusal, Op::Start]].concat();
			let expected = Refusal {
				command,
				code: code.to_owned(),
				description: DESCRIPTION.to_owned(),
			};
			assert_eq!(see(Command::Publish, &ops).seen, [Seen::Refused(expected)]);
		}
	}
	let refusal = Refusal {
		command: Command::CreateStream,
		code: code.to_owned(),
		description: DESCRIPTION.to_owned(),
	};
	assert_eq!(
		refusal.to_string(),
		"the server refused createStream: NetStream.Publish.Denied: why"
	);
}

/// A server that streams before it answers has accepted the play, and loses nothing, not even
/// the end or a failure behind it.
#[test]
fn early_media_starts_the_playback() {
	let early = Op::Media {
		type_id: 18,
		stream: 1,
		length: 9,
	};
	let ops = [
		&RESULTS[..],
		&[early.clone(), Op::Start, Op::PlayStatus { stream: 1 }, early.clone()],
	]
	.concat();
	let seen = see(Command::Play, &ops).seen;
	assert!(
		matches!(
			&seen[..],
			[Seen::Ready(_), Seen::Message(Message::Data { data, .. }), Seen::Message(Message::End)] if data.len() == 9
		),
		"{seen:?}"
	);
	let seen = see(Command::Play, &[&RESULTS[..], &[Op::PlayStatus { stream: 1 }]].concat()).seen;
	assert!(
		matches!(&seen[..], [Seen::Ready(_), Seen::Message(Message::End)]),
		"{seen:?}"
	);

	let error = Op::Error { id: 0.0, code: "gone" };
	let seen = see(Command::Play, &[&RESULTS[..], &[early.clone(), error]].concat()).seen;
	assert!(
		matches!(&seen[..], [_, _, Seen::Error(error)] if error == "the server ended the stream: gone: why"),
		"{seen:?}"
	);

	// Media means nothing to a publisher, nor to a player before it asked.
	let seen = see(Command::Publish, &[&RESULTS[..], std::slice::from_ref(&early)].concat()).seen;
	assert_eq!(seen, []);
	let seen = see(Command::Play, &[&RESULTS[..1], &[early]].concat()).seen;
	assert_eq!(seen, []);
}

/// The end is final: nothing after it is read or returned.
#[test]
fn nothing_follows_the_end() {
	let mut peer = Peer::default();
	let ops = [&RESULTS[..], &[Op::Start, Op::PlayStatus { stream: 1 }, Op::Ping(1)]].concat();
	let mut client = Client::play(config(), "live", "key", SEED);
	flush(client.io());
	client.io().read(&greeting()).unwrap();
	let mut client = pending(client.poll_ready(NOW));
	flush(client.io());
	client.io().read(&peer.encode_all(&ops, Command::Play)).unwrap();
	let mut player = ready(client.poll_ready(NOW));
	assert_eq!(player.poll_message(NOW).unwrap(), Some(Message::End));
	assert_eq!(player.poll_message(NOW).unwrap(), None);
	assert!(matches!(player.io().read(&[0]), Err(Error::Ended)));
}

/// A malformed answer is an error of its own, and what the client had to say still goes out.
#[test]
fn a_malformed_answer_fails_the_connection() {
	let streamless = Op::Result { id: 2.0, stream: None };
	let seen = see(Command::Play, &[&RESULTS[..1], &[streamless]].concat());
	assert_eq!(seen.seen, [Seen::Error(Error::NoStreamId.to_string())]);
	assert_eq!(seen.replies.messages.len(), 4, "{:?}", seen.replies.messages);
	let seen = see(Command::Play, &[Op::Codeless]);
	assert_eq!(seen.seen, [Seen::Error(Error::NoStatusCode.to_string())]);

	let mut client = Client::publish(config(), "live", "key", SEED);
	flush(client.io());
	client.io().read(&[4]).unwrap();
	assert!(matches!(
		client.poll_ready(NOW),
		Step::Failed {
			error: Error::Version,
			..
		}
	));

	let key = "k".repeat(1 << 16);
	let mut client = Client::publish(config(), "live", &key, SEED);
	flush(client.io());
	let input = [greeting(), Peer::default().encode_all(&RESULTS, Command::Publish)].concat();
	client.io().read(&input).unwrap();
	assert!(matches!(
		client.poll_ready(NOW),
		Step::Failed {
			error: Error::Amf0(_),
			..
		}
	));
}

/// `connect` carries the application, the URL, and the configured properties, which win.
#[test]
fn connect_sends_the_configured_properties() {
	let mut config = config();
	let properties = [
		("capsEx".to_owned(), Amf0Value::Number(2.0)),
		("flashVer".to_owned(), string("mine")),
	];
	config.connect_properties = properties.clone().into();
	let outcome = drive(
		Client::publish(config, "live", "key", SEED),
		std::iter::once(&greeting()[..]),
	);
	let [(_, 0, RtmpMessage::Amf0Command { command_object, .. })] = &outcome.replies.messages[..] else {
		panic!("only connect is due: {:?}", outcome.replies.messages);
	};
	let mut expected = HashMap::from(properties);
	expected.insert("app".to_owned(), string("live"));
	expected.insert("tcUrl".to_owned(), string(URL));
	expected.insert("objectEncoding".to_owned(), Amf0Value::Number(0.0));
	assert_eq!(command_object, &Amf0Value::Object(expected));
}

/// The role keeps what the server advertised when it accepted the connection.
#[test]
fn the_role_knows_what_the_server_advertised() {
	let support = |fourcc| {
		Some(FourCcSupport {
			any: false,
			fourccs: vec![fourcc],
		})
	};
	let connected = Connected {
		caps_ex: 3,
		video_fourccs: support(*b"av01"),
		audio_fourccs: support(*b"Opus"),
	};
	for request in [Command::Publish, Command::Play] {
		let seen = see(request, &[&RESULTS[..], &[Op::Start]].concat()).seen;
		assert_eq!(seen, [Seen::Ready(connected.clone())]);
	}
}

/// Finishing unpublishes and keeps what is queued to be sent, and nothing more is read.
#[test]
fn finishing_keeps_the_last_bytes() {
	let (_, mut publisher) = publisher();
	publisher.send_audio(FRAME, RtmpTimestamp::new(0)).unwrap();
	let queued = publisher.io().outgoing().len();
	let mut io = publisher.finish(NOW).unwrap();
	assert!(io.outgoing().len() > queued);
	assert!(matches!(io.read(&[0]), Err(Error::Ended)));
}

/// The client speaks first, so it reads nothing before its opening went out.
#[test]
fn the_client_opens_the_handshake() {
	let mut client = Client::play(config(), "live", "key", SEED);
	assert!(matches!(client.io().read(&[3]), Err(Error::Unsent)));
	assert_eq!(flush(client.io()).len(), 1 + 1536);
	client.io().read(&[3]).unwrap();
}

fn publisher() -> (Peer, Publisher) {
	let mut peer = Peer::default();
	let mut client = Client::publish(config(), "live", "key", SEED);
	flush(client.io());
	let ops = [&RESULTS[..], &[Op::Start]].concat();
	let input = [greeting(), peer.encode_all(&ops, Command::Publish)].concat();
	client.io().read(&input).unwrap();
	let mut publisher = ready(client.poll_ready(NOW));
	assert_eq!(publisher.poll_status(NOW).unwrap(), None);
	flush(publisher.io());
	(peer, publisher)
}

/// A server that ends the publish says why, and answers it asks for keep flowing meanwhile.
#[test]
fn a_publisher_hears_why_the_server_ends_it() {
	let (mut peer, mut publisher) = publisher();
	publisher.send_video(FRAME, RtmpTimestamp::new(1)).unwrap();
	let media = publisher.io().outgoing().len();
	assert!(publisher.io().wants_read());
	let code = "NetStream.Publish.Denied";
	let ops = [
		Op::Start,
		Op::Ping(1),
		Op::Status {
			stream: 1,
			level: "error",
			code,
		},
	];
	publisher.io().read(&peer.encode_all(&ops, Command::Publish)).unwrap();
	assert!(matches!(
		publisher.poll_status(NOW),
		Err(Error::Status { code: seen, description }) if seen == code && description == DESCRIPTION
	));
	assert!(publisher.io().outgoing().len() > media);
	assert!(matches!(publisher.poll_status(NOW), Err(Error::Ended)));
	let sent = publisher.send_video(FRAME, RtmpTimestamp::new(2));
	assert!(matches!(sent, Err(Error::Ended)));
	assert!(matches!(publisher.finish(NOW), Err(Error::Ended)));
}

/// A frame too long for RTMP queues nothing and leaves the publish going.
#[test]
fn an_oversized_frame_is_refused() {
	let (_, mut publisher) = publisher();
	let error = publisher.send_data(vec![0; 1 << 24].into(), RtmpTimestamp::new(0));
	assert!(matches!(error, Err(Error::MessageTooLong { size: 0x100_0000 })));
	assert!(publisher.io().outgoing().is_empty());
	publisher.send_data(FRAME, RtmpTimestamp::new(0)).unwrap();
}
