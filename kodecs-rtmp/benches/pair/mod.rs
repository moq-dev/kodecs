//! A client and a server joined without a socket.

use std::time::Duration;

use kodecs_rtmp::client::{self, Role};
use kodecs_rtmp::server::{Config, Request, Step};
use kodecs_rtmp::{Client, Io, Server};

/// Takes what `io` holds, as writing it to a socket does.
pub fn sent(io: &mut Io) -> Vec<u8> {
	let bytes = io.outgoing().to_vec();
	io.sent(bytes.len());
	bytes
}

/// Runs both handshakes, returning the `connect` the server has yet to read.
pub fn greeted<R: Role>(mut client: Client<R>) -> (Client<R>, Server, Vec<u8>) {
	let mut server = Server::new(Config::default(), [1; 32]);
	server.io().read(&sent(client.io())).unwrap();
	server = serving(server.poll_request(Duration::ZERO));
	client.io().read(&sent(server.io())).unwrap();
	client = dialing(client.poll_ready(Duration::ZERO));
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

fn serving(step: Step) -> Server {
	match step {
		Step::Pending(server) => server,
		Step::Request(_) => panic!("the client requested already"),
		Step::Failed { error, .. } => panic!("{error}"),
	}
}

fn dialing<R>(step: client::Step<R>) -> Client<R> {
	match step {
		client::Step::Pending(client) => client,
		client::Step::Ready(_) => panic!("the server accepted already"),
		client::Step::Refused { refusal, .. } => panic!("{refusal}"),
		client::Step::Failed { error, .. } => panic!("{error}"),
	}
}
