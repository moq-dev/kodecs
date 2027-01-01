//! A client and a server joined without a socket.

use std::io::IoSlice;
use std::time::Duration;

use kodecs_rtmp::client::{self, Role};
use kodecs_rtmp::server::{Config, Request, Step};
use kodecs_rtmp::{Client, Io, Server};

/// Takes what `io` holds, as writing it to a socket does.
pub fn sent(io: &mut Io) -> Vec<u8> {
	let mut bytes = Vec::with_capacity(io.outgoing_len());
	while io.outgoing_len() != 0 {
		let mut slices = [IoSlice::new(&[]); 16];
		let n = io.outgoing_slices(&mut slices);
		assert!(n > 0);
		let start = bytes.len();
		for slice in &slices[..n] {
			bytes.extend_from_slice(slice);
		}
		io.sent(bytes.len() - start);
	}
	bytes
}

/// Stop just before the client builds `connect`.
pub fn greeting<R: Role>(mut client: Client<R>, config: Config) -> (Client<R>, Server) {
	let mut server = Server::new(config, [1; 32]);
	server.io().read(&sent(client.io())).unwrap();
	server = serving(server.poll_request(Duration::ZERO));
	client.io().read(&sent(server.io())).unwrap();
	(client, server)
}

/// Runs both handshakes, returning the `connect` the server has yet to read.
pub fn greeted<R: Role>(client: Client<R>) -> (Client<R>, Server, Vec<u8>) {
	let (client, server) = greeting(client, Config::default());
	finish(client, server)
}

pub fn finish<R: Role>(client: Client<R>, mut server: Server) -> (Client<R>, Server, Vec<u8>) {
	let mut client = dialing(client.poll_ready(Duration::ZERO));
	// C2 ends the handshake.
	let mut last = sent(client.io());
	let connect = last.split_off(1536);
	server.io().read(&last).unwrap();
	(client, serving(server.poll_request(Duration::ZERO)), connect)
}

/// Runs `client` until its request reaches the server.
pub fn request<R: Role>(client: Client<R>) -> (Client<R>, Request) {
	let (mut client, mut server, mut up) = greeted(client);
	loop {
		let mut down = sent(server.io());
		server.io().read(&up).unwrap();
		server = match server.poll_request(Duration::ZERO) {
			Step::Request(request) => return (client, request),
			step => serving(step),
		};
		down.extend(sent(server.io()));
		client.io().read(&down).unwrap();
		client = dialing(client.poll_ready(Duration::ZERO));
		up = sent(client.io());
	}
}

pub fn serving(step: Step) -> Server {
	match step {
		Step::Pending(server) => server,
		Step::Request(_) => panic!("the client requested already"),
		Step::Failed { error, .. } => panic!("{error}"),
	}
}

pub fn dialing<R>(step: client::Step<R>) -> Client<R> {
	match step {
		client::Step::Pending(client) => client,
		client::Step::Ready(_) => panic!("the server accepted already"),
		client::Step::Refused { refusal, .. } => panic!("{refusal}"),
		client::Step::Failed { error, .. } => panic!("{error}"),
	}
}
