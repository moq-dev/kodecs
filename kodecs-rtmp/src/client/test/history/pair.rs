//! A real client connected to a real server, each driven on its own, with the bytes between
//! them in flight until a delivery hands them over in one read.

use super::{Handed, State, greeted, poll};
use crate::client::test::{SEED, config, flush};
use crate::client::{Client, Role};
use crate::drive::client::Driven;
use crate::server::{Message, Request, Step};
use crate::time::RtmpTimestamp;
use crate::{Error, Io, Server, server};
use klaw::{Disabled, History, ReplayCx};
use std::mem;
use std::time::Duration;

const NOW: Duration = Duration::ZERO;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// Everything the client sent reaches the server in one read.
	ToServer,
	/// Everything the server sent reaches the client in one read.
	ToClient,
	/// The server accepts the request.
	Accept,
	/// The server rejects the request.
	Reject,
	/// The playing server sends a video message.
	ServerMedia,
	/// The playing server finishes the playback.
	ServerFinish,
	/// The publishing client sends a video message and finishes.
	ClientFinish,
}

const EVENTS: [Event; 7] = [
	Event::ToServer,
	Event::ToClient,
	Event::Accept,
	Event::Reject,
	Event::ServerMedia,
	Event::ServerFinish,
	Event::ClientFinish,
];

enum Serving {
	Opening(Server),
	Requested(Request),
	Publisher(server::Publisher),
	Player(server::Player),
	Over(Over),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
	Rejected,
	Finished,
	/// The client finished.
	Ended,
}

/// Both ends after a replay, and what crossed between them.
struct Seen<R> {
	client: Option<State<R>>,
	server: Option<Serving>,
	to_server: Vec<u8>,
	to_client: Vec<u8>,
	/// What the client's driver was handed.
	handed: Vec<Handed>,
	/// How many video messages each side sent and the server received.
	client_sent: usize,
	server_sent: usize,
	server_received: usize,
}

impl<R: Driven> Seen<R> {
	fn step(&mut self, event: Event) -> Result<(), Disabled> {
		let (Some(client), Some(server)) = (self.client.take(), self.server.take()) else {
			panic!("both ends stay between steps");
		};
		let (mut client, mut server) = self.apply(event, client, server)?;
		if !matches!(client, State::Over) {
			self.to_server.extend(flush(super::io(&mut client)));
		}
		if let Some(io) = serving_io(&mut server) {
			self.to_client.extend(flush(io));
		}
		self.client = Some(client);
		self.server = Some(server);
		Ok(())
	}

	fn apply(
		&mut self,
		event: Event,
		mut client: State<R>,
		mut server: Serving,
	) -> Result<(State<R>, Serving), Disabled> {
		match event {
			Event::ToServer if !self.to_server.is_empty() => {
				let bytes = mem::take(&mut self.to_server);
				// The server closed the socket.
				if let Some(io) = serving_io(&mut server) {
					io.read(&bytes).expect("the server reads whatever is sent");
					server = self.serve(server).expect("an honest client never fails the server");
				}
			}
			Event::ToClient if !self.to_client.is_empty() => {
				let bytes = mem::take(&mut self.to_client);
				if !matches!(client, State::Over) {
					super::io(&mut client)
						.read(&bytes)
						.expect("a client reads whatever is sent");
					client = poll(client, NOW, &mut self.handed, &mut self.to_server);
				}
			}
			Event::ClientFinish => {
				let State::Ready(role) = client else {
					return Err(Disabled);
				};
				let mut io = role.finish().map_err(|_| Disabled)?;
				self.client_sent += 1;
				self.handed.push(Handed::Finished);
				self.to_server.extend(flush(&mut io));
				client = State::Over;
			}
			Event::Accept => {
				server = match server {
					Serving::Requested(Request::Publish(publish)) => {
						Serving::Publisher(publish.accept(NOW).expect("the request stands"))
					}
					Serving::Requested(Request::Play(play)) => {
						Serving::Player(play.accept(NOW).expect("the request stands"))
					}
					_ => return Err(Disabled),
				}
			}
			Event::Reject => {
				let Serving::Requested(request) = server else {
					return Err(Disabled);
				};
				let io = match request {
					Request::Publish(publish) => publish.reject("NetStream.Publish.Denied", "", NOW),
					Request::Play(play) => play.reject("NetStream.Play.Failed", "", NOW),
				};
				self.to_client.extend(flush(&mut io.unwrap()));
				server = Serving::Over(Over::Rejected);
			}
			Event::ServerMedia | Event::ServerFinish => {
				let Serving::Player(mut player) = server else {
					return Err(Disabled);
				};
				if event == Event::ServerMedia {
					let data = [0x17][..].into();
					player.send_video(data, RtmpTimestamp::new(0)).unwrap();
					self.server_sent += 1;
					server = Serving::Player(player);
				} else {
					self.to_client.extend(flush(&mut player.finish(NOW).unwrap()));
					server = Serving::Over(Over::Finished);
				}
			}
			Event::ToServer | Event::ToClient => return Err(Disabled),
		}
		Ok((client, server))
	}

	/// Polls the server until it has nothing more.
	fn serve(&mut self, server: Serving) -> Result<Serving, Error> {
		Ok(match server {
			Serving::Opening(server) => match server.poll_request(NOW) {
				Step::Pending(server) => Serving::Opening(server),
				Step::Request(request) => return self.serve(Serving::Requested(request)),
				Step::Failed { error, .. } => return Err(error),
			},
			Serving::Requested(mut request) => {
				let withdrawn = match &mut request {
					Request::Publish(publish) => publish.poll_closed(NOW)?,
					Request::Play(play) => play.poll_closed(NOW)?,
				};
				assert!(!withdrawn, "a client waits for its answer");
				Serving::Requested(request)
			}
			Serving::Publisher(mut publisher) => loop {
				match publisher.poll_message(NOW)? {
					None => break Serving::Publisher(publisher),
					Some(Message::End) => break Serving::Over(Over::Ended),
					Some(_) => self.server_received += 1,
				}
			},
			Serving::Player(mut player) => {
				assert!(!player.poll_closed(NOW)?, "a player only closes its socket");
				Serving::Player(player)
			}
			Serving::Over(_) => server,
		})
	}

	/// The client was handed exactly the media the server sent, once ready.
	fn played(&self, last: &[Handed]) -> bool {
		let media = vec![Handed::Media(0); self.server_sent];
		self.handed == [&[Handed::Ready], &media[..], last].concat()
	}
}

/// The bytes of a server whose connection is not over.
fn serving_io(server: &mut Serving) -> Option<&mut Io> {
	match server {
		Serving::Opening(server) => Some(server.io()),
		Serving::Requested(request) => Some(request.io()),
		Serving::Publisher(publisher) => Some(publisher.io()),
		Serving::Player(player) => Some(player.io()),
		Serving::Over(_) => None,
	}
}

struct Pair<R> {
	client: fn() -> Client<R>,
}

impl<R: Driven + Role> History for Pair<R> {
	type Event = Event;
	type Observation = Seen<R>;

	fn events(&self, _: &[Event], _: &Seen<R>, out: &mut Vec<Event>) {
		out.extend(EVENTS);
	}

	fn replay(&self, history: &[Event], _cx: &mut ReplayCx) -> Result<Seen<R>, Disabled> {
		let mut seen = Seen {
			client: None,
			server: None,
			to_server: Vec::new(),
			to_client: Vec::new(),
			handed: Vec::new(),
			client_sent: 0,
			server_sent: 0,
			server_received: 0,
		};
		let mut client = poll(
			State::Opening((self.client)()),
			NOW,
			&mut seen.handed,
			&mut seen.to_server,
		);
		seen.to_server.extend(flush(super::io(&mut client)));
		seen.client = Some(client);
		seen.server = Some(Serving::Opening(server::test::greeted()));
		for event in history {
			seen.step(*event)?;
		}
		Ok(seen)
	}

	/// Once nothing is in flight, each end stands where the other put it and has everything the
	/// other sent.
	fn invariant(&self, seen: &Seen<R>) -> Result<(), &'static str> {
		if seen.handed.contains(&Handed::Failed) {
			return Err("AnHonestPairNeverFails");
		}
		if !(seen.to_server.is_empty() && seen.to_client.is_empty()) {
			return Ok(());
		}
		let (Some(client), Some(server)) = (&seen.client, &seen.server) else {
			panic!("both ends stay between steps");
		};
		let agreed = match (client, server) {
			(State::Opening(_), Serving::Requested(_)) => seen.handed.is_empty(),
			(State::Ready(_), Serving::Publisher(_)) => seen.played(&[]),
			(State::Ready(_), Serving::Player(_)) => seen.played(&[]),
			(State::Over, Serving::Over(Over::Rejected)) => matches!(seen.handed[..], [Handed::Refused(_)]),
			(State::Over, Serving::Over(Over::Finished)) => seen.played(&[Handed::End]),
			(State::Over, Serving::Over(Over::Ended)) => {
				seen.played(&[Handed::Finished]) && seen.server_received == seen.client_sent
			}
			_ => false,
		};
		if agreed { Ok(()) } else { Err("BothEndsAgree") }
	}

	fn quiet(&self, seen: &Seen<R>) -> Result<(), &'static str> {
		match (&seen.client, &seen.server) {
			(Some(State::Over), Some(Serving::Over(_))) => Ok(()),
			_ => Err("Wedged"),
		}
	}
}

/// A publisher sends its only message when it finishes, so every schedule must end.
#[test]
fn a_publishing_client_and_server_agree() {
	let client = || greeted(Client::publish(config(), "live", "key", SEED));
	klaw::history(Pair { client })
		.max_depth(12)
		.cover_quiet("Published", |_, seen| {
			matches!(seen.server, Some(Serving::Over(Over::Ended))) && seen.server_received > 0
		})
		.cover_quiet("Refused", |_, seen| matches!(seen.handed[..], [Handed::Refused(_)]))
		.check()
		.unwrap();
}

/// Playback can send more media indefinitely. Twelve steps reach both a finish and a refusal.
#[test]
fn a_playing_client_and_server_agree() {
	let client = || greeted(Client::play(config(), "live", "key", SEED));
	klaw::history(Pair { client })
		.up_to(12)
		.cover_quiet("Played", |_, seen| {
			seen.handed.last() == Some(&Handed::End) && seen.server_sent > 0
		})
		.cover_quiet("Refused", |_, seen| matches!(seen.handed[..], [Handed::Refused(_)]))
		.check()
		.unwrap();
}
