//! The work every media frame and connection costs: chunking a message, the handshake's HMACs,
//! and a video frame through a publishing client and the server receiving it.
//!
//! Run with `cargo bench -p kodecs-rtmp --bench throughput`.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use kodecs_rtmp::amf0::Amf0Value;
use kodecs_rtmp::chunk_io::{ChunkSerializer, Packet};
use kodecs_rtmp::client;
use kodecs_rtmp::handshake::{Handshake, HandshakeStep, PeerType};
use kodecs_rtmp::messages::{MessagePayload, RtmpMessage};
use kodecs_rtmp::server::{Config, Message, Player, Publisher as ServerPublisher, Request, Step};
use kodecs_rtmp::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionEvent, ClientSessionResult, PublishMode,
	ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use kodecs_rtmp::time::RtmpTimestamp;
use kodecs_rtmp::{Client, Server};
use swole::bench;

/// Video frame sizes: a small delta frame, a typical keyframe, and a large one.
const FRAMES: [usize; 3] = [1024, 16384, 262144];

/// Chunk size and message length, named `chunk_<n>/<length>`.
#[derive(Clone, Copy)]
struct Chunking {
	chunk: u32,
	length: usize,
}

impl fmt::Display for Chunking {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "chunk_{}/{}", self.chunk, self.length)
	}
}

fn chunkings() -> Vec<Chunking> {
	let mut cases = Vec::new();
	for chunk in [128, 4096, 65536] {
		for length in FRAMES {
			cases.push(Chunking { chunk, length });
		}
	}
	cases
}

fn video(length: usize, timestamp: u32) -> MessagePayload {
	RtmpMessage::VideoData {
		data: Bytes::from(vec![0x17; length]),
	}
	.into_message_payload(RtmpTimestamp::new(timestamp), 1)
	.unwrap()
}

/// A serializer that already sent one frame on the video CSID, so the measured one takes the
/// compressed header every frame after the first does.
struct Serializing {
	serializer: ChunkSerializer,
	frame: MessagePayload,
}

fn serializing(case: Chunking) -> Serializing {
	let mut serializer = ChunkSerializer::new();
	serializer
		.set_max_chunk_size(case.chunk, RtmpTimestamp::new(0))
		.unwrap();
	serializer.serialize(&video(case.length, 0), false, false).unwrap();
	Serializing {
		serializer,
		frame: video(case.length, 33),
	}
}

#[bench(args = chunkings(), setup = serializing, bytes = |case: Chunking| case.length)]
fn rtmp_serialize(input: &mut Serializing) -> Packet {
	input.serializer.serialize(&input.frame, false, false).unwrap()
}

/// A full client and server handshake, both sides' digests computed and checked.
#[bench(items = 1)]
fn rtmp_handshake() -> (Vec<u8>, Vec<u8>) {
	let (client, c0c1) = Handshake::with_seed(PeerType::Client, 1).generate_outbound_p0_and_p1();
	let HandshakeStep::InProgress {
		handshake: server,
		response_bytes: s0s1s2,
	} = Handshake::with_seed(PeerType::Server, 2).process_bytes(&c0c1).unwrap()
	else {
		panic!("the server completed before C2");
	};
	let HandshakeStep::Completed { response_bytes: c2, .. } = client.process_bytes(&s0s1s2).unwrap() else {
		panic!("the client did not complete on S0S1S2");
	};
	let HandshakeStep::Completed { remaining_bytes, .. } = server.process_bytes(&c2).unwrap() else {
		panic!("the server did not complete on C2");
	};
	(c2, remaining_bytes)
}

/// A client and server session that reached publishing against each other.
fn publishing() -> (ClientSessionAny, ServerSessionAny) {
	let elapsed = Duration::ZERO;
	let (server, initial) = ServerSession::new(ServerSessionConfig::new()).unwrap();
	let mut server = ServerSessionAny::from(server);
	let mut to_client: Vec<u8> = initial
		.into_iter()
		.flat_map(|result| match result {
			ServerSessionResult::OutboundResponse(packet) => packet.bytes,
			result => panic!("starting returned {result:?}"),
		})
		.collect();
	let mut client = ClientSession::new(ClientSessionConfig::new());
	let ClientSessionResult::OutboundResponse(connect) = client.request_connection("live".into(), elapsed).unwrap()
	else {
		panic!("connecting returned no packet");
	};
	let mut to_server = connect.bytes;
	let mut client = ClientSessionAny::from(client);

	for _ in 0..8 {
		if matches!(
			(&client, &server),
			(ClientSessionAny::Publishing(_), ServerSessionAny::Publishing(_))
		) {
			return (client, server);
		}

		let (mut next, results) = server.handle_input(&std::mem::take(&mut to_server), elapsed).unwrap();
		let mut results = VecDeque::from(results);
		while let Some(result) = results.pop_front() {
			match result {
				ServerSessionResult::OutboundResponse(packet) => to_client.extend(packet.bytes),
				ServerSessionResult::RaisedEvent(ServerSessionEvent::ConnectionRequested { .. }) => {
					let ServerSessionAny::ConnectRequested(session) = next else {
						panic!("connect requested in {next:?}");
					};
					let (session, emitted) = session.accept_connect(elapsed).unwrap();
					results.extend(emitted);
					next = session.into();
				}
				ServerSessionResult::RaisedEvent(ServerSessionEvent::PublishStreamRequested { .. }) => {
					let ServerSessionAny::PublishRequested(session) = next else {
						panic!("publish requested in {next:?}");
					};
					let (session, emitted) = session.accept_publish(elapsed).unwrap();
					results.extend(emitted);
					next = session.into();
				}
				_ => {}
			}
		}
		server = next;

		let (mut next, results) = client.handle_input(&std::mem::take(&mut to_client), elapsed).unwrap();
		for result in results {
			match result {
				ClientSessionResult::OutboundResponse(packet) => to_server.extend(packet.bytes),
				ClientSessionResult::RaisedEvent(ClientSessionEvent::ConnectionRequestAccepted { .. }) => {
					let ClientSessionAny::Connected(session) = &mut next else {
						panic!("connection accepted in {next:?}");
					};
					let ClientSessionResult::OutboundResponse(packet) = session
						.request_publishing("stream".into(), PublishMode::Live, elapsed)
						.unwrap()
					else {
						panic!("publishing returned no packet");
					};
					to_server.extend(packet.bytes);
				}
				_ => {}
			}
		}
		client = next;
	}
	panic!("the sessions never both reached publishing");
}

/// A publishing client and the frame it sends.
struct Publisher {
	client: ClientSessionAny,
	frame: Bytes,
}

fn publisher(length: usize) -> Publisher {
	Publisher {
		client: publishing().0,
		frame: Bytes::from(vec![0x17; length]),
	}
}

#[bench(args = FRAMES, setup = publisher, bytes = |length| length)]
fn rtmp_session_publish(input: &mut Publisher) -> Packet {
	let ClientSessionAny::Publishing(client) = &mut input.client else {
		unreachable!("the setup reached publishing");
	};
	let ClientSessionResult::OutboundResponse(packet) = client
		.publish_video_data(input.frame.clone(), RtmpTimestamp::new(33), false)
		.unwrap()
	else {
		panic!("publishing a frame returned no packet");
	};
	packet
}

/// A publishing server and one frame its client sent with a full (type 0) chunk header, which
/// decodes the same way however often it arrives.
struct Receiver {
	server: Option<ServerSessionAny>,
	bytes: Vec<u8>,
}

fn receiver(length: usize) -> Receiver {
	let (client, server) = publishing();
	let ClientSessionAny::Publishing(mut client) = client else {
		unreachable!("the setup reached publishing");
	};
	let ClientSessionResult::OutboundResponse(packet) = client
		.publish_video_data(Bytes::from(vec![0x17; length]), RtmpTimestamp::new(33), false)
		.unwrap()
	else {
		panic!("publishing a frame returned no packet");
	};
	Receiver {
		server: Some(server),
		bytes: packet.bytes,
	}
}

#[bench(args = FRAMES, setup = receiver, bytes = |length| length)]
fn rtmp_session_receive(input: &mut Receiver) -> Vec<ServerSessionResult> {
	let server = input.server.take().unwrap();
	let (server, results) = server.handle_input(&input.bytes, Duration::from_millis(33)).unwrap();
	// Every window's worth of frames also returns an acknowledgement.
	assert!(results.iter().any(|result| matches!(
		result,
		ServerSessionResult::RaisedEvent(ServerSessionEvent::VideoDataReceived { .. })
	)));
	input.server = Some(server);
	results
}

/// A client's bytes up to its request for `name`, `publish` or `play`, handshake included.
fn requesting(name: &str) -> (ChunkSerializer, Vec<u8>) {
	let (_, mut bytes) = Handshake::with_seed(PeerType::Client, 1).generate_outbound_p0_and_p1();
	// Nothing checks C2.
	bytes.extend([0; 1536]);
	let mut serializer = ChunkSerializer::new();
	bytes.extend(
		serializer
			.set_max_chunk_size(4096, RtmpTimestamp::new(0))
			.unwrap()
			.bytes,
	);
	let string = |value: &str| Amf0Value::Utf8String(value.into());
	let connect = Amf0Value::Object([("app".to_owned(), string("live"))].into());
	for (name, stream, object, arguments) in [
		("connect", 0, connect, vec![]),
		("createStream", 0, Amf0Value::Null, vec![]),
		(name, 1, Amf0Value::Null, vec![string("stream"), string("live")]),
	] {
		let command = RtmpMessage::Amf0Command {
			command_name: name.into(),
			transaction_id: 1.0,
			command_object: object,
			additional_arguments: arguments,
		};
		let payload = command.into_message_payload(RtmpTimestamp::new(0), stream).unwrap();
		bytes.extend(serializer.serialize(&payload, false, false).unwrap().bytes);
	}
	(serializer, bytes)
}

fn request(bytes: &[u8]) -> Request {
	let mut server = Server::new(Config::default(), [0; 32]);
	server.io().read(bytes).unwrap();
	match server.poll_request(Duration::ZERO) {
		Step::Request(request) => request,
		Step::Pending(_) => panic!("the client requested nothing"),
		Step::Failed { error, .. } => panic!("the connection failed: {error}"),
	}
}

/// [`Receiver`] for the role-based server.
struct RoleReceiver {
	publisher: ServerPublisher,
	bytes: Vec<u8>,
}

fn role_receiver(length: usize) -> RoleReceiver {
	let (mut serializer, bytes) = requesting("publish");
	let Request::Publish(publish) = request(&bytes) else {
		panic!("the client asked to publish");
	};
	let mut publisher = publish.accept(Duration::ZERO).unwrap();
	assert_eq!(publisher.poll_message(Duration::ZERO).unwrap(), None);
	RoleReceiver {
		publisher,
		bytes: serializer.serialize(&video(length, 33), true, false).unwrap().bytes,
	}
}

/// The receive path of [`rtmp_session_receive`] through the role-based server.
#[bench(args = FRAMES, setup = role_receiver, bytes = |length| length)]
fn rtmp_server_receive(input: &mut RoleReceiver) -> Option<Message> {
	let now = Duration::from_millis(33);
	let io = input.publisher.io();
	io.sent(io.outgoing().len());
	io.read(&input.bytes).unwrap();
	let message = input.publisher.poll_message(now).unwrap();
	assert!(matches!(message, Some(Message::Video { .. })));
	assert!(input.publisher.poll_message(now).unwrap().is_none());
	message
}

/// A playing server and the frame it sends.
struct Playing {
	player: Player,
	frame: Bytes,
}

fn playing(length: usize) -> Playing {
	let Request::Play(play) = request(&requesting("play").1) else {
		panic!("the client asked to play");
	};
	Playing {
		player: play.accept(Duration::ZERO).unwrap(),
		frame: Bytes::from(vec![0x17; length]),
	}
}

#[bench(args = FRAMES, setup = playing, bytes = |length| length)]
fn rtmp_server_send(input: &mut Playing) -> usize {
	let player = &mut input.player;
	player.send_video(input.frame.clone(), RtmpTimestamp::new(33)).unwrap();
	let length = player.io().outgoing().len();
	player.io().sent(length);
	length
}

/// A client's role once a server accepted its request, and the serializer that server sends with.
fn accepted<R: client::Role>(mut client: Client<R>, code: &str) -> (ChunkSerializer, R) {
	let (_, mut bytes) = Handshake::with_seed(PeerType::Server, 1).generate_outbound_p0_and_p1();
	// Nothing checks S2.
	bytes.extend([0; 1536]);
	let time = RtmpTimestamp::new(0);
	let mut serializer = ChunkSerializer::new();
	bytes.extend(serializer.set_max_chunk_size(4096, time).unwrap().bytes);
	let status = Amf0Value::Object([("code".to_owned(), Amf0Value::Utf8String(code.into()))].into());
	for (name, transaction_id, argument) in [
		("_result", 1.0, Amf0Value::Null),
		("_result", 2.0, Amf0Value::Number(1.0)),
		("onStatus", 0.0, status),
	] {
		let command = RtmpMessage::Amf0Command {
			command_name: name.into(),
			transaction_id,
			command_object: Amf0Value::Null,
			additional_arguments: vec![argument],
		};
		let payload = command.into_message_payload(time, 1).unwrap();
		bytes.extend(serializer.serialize(&payload, false, false).unwrap().bytes);
	}
	let io = client.io();
	io.sent(io.outgoing().len());
	io.read(&bytes).unwrap();
	match client.poll_ready(Duration::ZERO) {
		client::Step::Ready(role) => (serializer, role),
		client::Step::Pending(_) => panic!("the server accepted nothing"),
		client::Step::Refused { refusal, .. } => panic!("{refusal}"),
		client::Step::Failed { error, .. } => panic!("the connection failed: {error}"),
	}
}

/// A playing client and one frame its server sent, as [`Receiver`] holds a server's.
struct ClientReceiver {
	player: client::Player,
	bytes: Vec<u8>,
}

fn client_receiver(length: usize) -> ClientReceiver {
	let client = Client::play(client::Config::default(), "live", "stream", [0; 32]);
	let (mut serializer, mut player) = accepted(client, "NetStream.Play.Start");
	assert_eq!(player.poll_message(Duration::ZERO).unwrap(), None);
	ClientReceiver {
		player,
		bytes: serializer.serialize(&video(length, 33), true, false).unwrap().bytes,
	}
}

#[bench(args = FRAMES, setup = client_receiver, bytes = |length| length)]
fn rtmp_client_receive(input: &mut ClientReceiver) -> Option<client::Message> {
	let now = Duration::from_millis(33);
	let io = input.player.io();
	io.sent(io.outgoing().len());
	io.read(&input.bytes).unwrap();
	let message = input.player.poll_message(now).unwrap();
	assert!(matches!(message, Some(client::Message::Video { .. })));
	assert!(input.player.poll_message(now).unwrap().is_none());
	message
}

/// A publishing client and the frame it sends.
struct ClientSender {
	publisher: client::Publisher,
	frame: Bytes,
}

fn client_sender(length: usize) -> ClientSender {
	let client = Client::publish(client::Config::default(), "live", "stream", [0; 32]);
	ClientSender {
		publisher: accepted(client, "NetStream.Publish.Start").1,
		frame: Bytes::from(vec![0x17; length]),
	}
}

/// The send path of [`rtmp_session_publish`] through the role-based client.
#[bench(args = FRAMES, setup = client_sender, bytes = |length| length)]
fn rtmp_client_send(input: &mut ClientSender) -> usize {
	let publisher = &mut input.publisher;
	publisher
		.send_video(input.frame.clone(), RtmpTimestamp::new(33))
		.unwrap();
	let length = publisher.io().outgoing().len();
	publisher.io().sent(length);
	length
}

fn main() {
	swole::main();
}
