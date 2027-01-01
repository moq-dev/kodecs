//! The work every connection and media frame costs: both ends' way to a request, and a video
//! frame through each role.
//!
//! Run with `cargo bench -p kodecs-rtmp --bench throughput`.

mod pair;

use std::hint::black_box;
use std::io::IoSlice;
use std::time::Duration;

use bytes::Bytes;
use kodecs_rtmp::client::{self, Role};
use kodecs_rtmp::server::{self, Message, Request};
use kodecs_rtmp::time::RtmpTimestamp;
use kodecs_rtmp::{Client, Io, Server};
use swole::bench;

use crate::pair::sent;

/// Video frame sizes: a small delta frame, a typical keyframe, and a large one.
const FRAMES: [usize; 3] = [1024, 16384, 262144];
const NOW: Duration = Duration::from_millis(33);
const TIME: RtmpTimestamp = RtmpTimestamp { value: 33 };

fn frame(length: usize) -> Bytes {
	Bytes::from(vec![0x17; length])
}

fn publish() -> Client<client::Publisher> {
	Client::publish(client::Config::default(), "live", "stream", [0; 32])
}

fn play() -> Client<client::Player> {
	Client::play(client::Config::default(), "live", "stream", [0; 32])
}

/// A full client and server simple handshake.
#[bench(items = 1)]
fn rtmp_handshake() -> (Client<client::Publisher>, Server, Vec<u8>) {
	pair::greeted(publish())
}

/// Both ends of a connection up to the client's request, handshake included.
#[bench(items = 1)]
fn rtmp_connect() -> (Client<client::Publisher>, Request) {
	pair::request(publish())
}

/// Measure each poll that builds a command, with the peer's input already buffered.
/// Include a default override and a nested value on both sides.
mod rtmp_connect_properties {
	use super::{Client, NOW, Server, client, pair, publish, sent, server};
	use kodecs_rtmp::amf0::Amf0Value;
	use std::collections::HashMap;
	use swole::bench;

	fn properties(version: &str) -> HashMap<String, Amf0Value> {
		let mut props: HashMap<_, _> = (0..16)
			.map(|i| (format!("field{i}"), Amf0Value::Number(f64::from(i))))
			.collect();
		props.insert(version.to_owned(), Amf0Value::Utf8String("test".into()));
		props.insert(
			"fourCcList".into(),
			Amf0Value::StrictArray(vec![Amf0Value::Utf8String("avc1".into())]),
		);
		props
	}

	fn client_input() -> Client<client::Publisher> {
		let mut config = client::Config::default();
		config.tc_url = Some("rtmp://example.org/live".into());
		config.connect_properties = properties("flashVer");
		let client = Client::publish(config, "live", "stream", [0; 32]);
		pair::greeting(client, server::Config::default()).0
	}

	#[bench(setup = client_input, items = 1)]
	fn connect(client: Client<client::Publisher>) -> Client<client::Publisher> {
		let mut client = pair::dialing(client.poll_ready(NOW));
		assert!(client.io().outgoing_len() > 1536); // C2 and the command.
		client
	}

	fn server_input() -> Server {
		let mut config = server::Config::default();
		config.connect_properties = properties("fmsVer");
		let (client, server) = pair::greeting(publish(), config);
		let (_, mut server, command) = pair::finish(client, server);
		sent(server.io());
		server.io().read(&command).unwrap();
		server
	}

	#[bench(setup = server_input, items = 1)]
	fn result(server: Server) -> Server {
		let mut server = pair::serving(server.poll_request(NOW));
		assert!(server.io().outgoing_len() > 0);
		server
	}
}

/// Hands `client` its server's answer.
fn ready<R: Role>(mut client: Client<R>, server: &mut Io) -> R {
	client.io().read(&sent(server)).unwrap();
	match client.poll_ready(NOW) {
		client::Step::Ready(role) => role,
		_ => panic!("the server accepted"),
	}
}

fn publishing() -> (client::Publisher, server::Publisher) {
	let (client, Request::Publish(request)) = pair::request(publish()) else {
		panic!("the client asked to publish");
	};
	let mut server = request.accept(NOW).unwrap();
	assert_eq!(server.poll_message(NOW).unwrap(), None);
	(ready(client, server.io()), server)
}

fn playing() -> (client::Player, server::Player) {
	let (client, Request::Play(request)) = pair::request(play()) else {
		panic!("the client asked to play");
	};
	let mut server = request.accept(NOW).unwrap();
	let mut client = ready(client, server.io());
	while client.poll_message(NOW).unwrap().is_some() {}
	(client, server)
}

/// A role and what it sends or receives. A received frame is the first of its connection, whose
/// full (type 0) chunk header decodes the same way however often it arrives.
struct Input<R, B> {
	role: R,
	frame: B,
}

fn server_receiver(length: usize) -> Input<server::Publisher, Vec<u8>> {
	let (mut client, role) = publishing();
	client.send_video(frame(length), TIME).unwrap();
	let frame = sent(client.io());
	Input { role, frame }
}

#[bench(args = FRAMES, setup = server_receiver, bytes = |length| length)]
fn rtmp_server_receive(input: &mut Input<server::Publisher, Vec<u8>>) -> Option<Message> {
	let io = input.role.io();
	// Every window's worth of frames also queues an acknowledgement.
	io.sent(io.outgoing_len());
	io.read(&input.frame).unwrap();
	let message = input.role.poll_message(NOW).unwrap();
	assert!(matches!(message, Some(Message::Video { .. })));
	assert!(input.role.poll_message(NOW).unwrap().is_none());
	message
}

fn client_receiver(length: usize) -> Input<client::Player, Vec<u8>> {
	let (role, mut server) = playing();
	server.send_video(frame(length), TIME).unwrap();
	let frame = sent(server.io());
	Input { role, frame }
}

#[bench(args = FRAMES, setup = client_receiver, bytes = |length| length)]
fn rtmp_client_receive(input: &mut Input<client::Player, Vec<u8>>) -> Option<client::Message> {
	let io = input.role.io();
	io.sent(io.outgoing_len());
	io.read(&input.frame).unwrap();
	let message = input.role.poll_message(NOW).unwrap();
	assert!(matches!(message, Some(client::Message::Video { .. })));
	assert!(input.role.poll_message(NOW).unwrap().is_none());
	message
}

fn server_sender(length: usize) -> Input<server::Player, Bytes> {
	let role = playing().1;
	let frame = frame(length);
	Input { role, frame }
}

#[bench(args = FRAMES, setup = server_sender, bytes = |length| length)]
fn rtmp_server_send(input: &mut Input<server::Player, Bytes>) -> usize {
	input.role.send_video(input.frame.clone(), TIME).unwrap();
	written(input.role.io())
}

fn client_sender(length: usize) -> Input<client::Publisher, Bytes> {
	let role = publishing().0;
	let frame = frame(length);
	Input { role, frame }
}

#[bench(args = FRAMES, setup = client_sender, bytes = |length| length)]
fn rtmp_client_send(input: &mut Input<client::Publisher, Bytes>) -> usize {
	input.role.send_video(input.frame.clone(), TIME).unwrap();
	written(input.role.io())
}

/// Materialize every write vector, including every continuation, without copying the data.
fn written(io: &mut Io) -> usize {
	let length = io.outgoing_len();
	let mut total = 0;
	while io.outgoing_len() != 0 {
		let mut slices = [IoSlice::new(&[]); 16];
		let n = io.outgoing_slices(&mut slices);
		let written = black_box(&slices[..n]).iter().map(|slice| slice.len()).sum();
		assert_ne!(written, 0);
		io.sent(written);
		total += written;
	}
	assert_eq!(total, length);
	total
}

fn main() {
	swole::main();
}
