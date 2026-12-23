//! The work every connection and media frame costs: both ends' way to a request, and a video
//! frame through each role.
//!
//! Run with `cargo bench -p kodecs-rtmp --bench throughput`.

mod pair;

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

/// A full client and server handshake, both sides' digests computed and checked.
#[bench(items = 1)]
fn rtmp_handshake() -> (Client<client::Publisher>, Server, Vec<u8>) {
	pair::greeted(publish())
}

/// Both ends of a connection up to the client's request, handshake included.
#[bench(items = 1)]
fn rtmp_connect() -> (Client<client::Publisher>, Request) {
	pair::request(publish())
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
	io.sent(io.outgoing().len());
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
	io.sent(io.outgoing().len());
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

/// Drops what `io` holds without copying it, returning its length.
fn written(io: &mut Io) -> usize {
	let length = io.outgoing().len();
	io.sent(length);
	length
}

fn main() {
	swole::main();
}
