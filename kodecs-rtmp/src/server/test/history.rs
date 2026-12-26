//! A bounded `klaw::history` check of the server's roles: every sequence of messages from a
//! client that may send anything in any order, and of answers from a driver that may give them
//! at any time, each replayed on a fresh connection.

use super::*;
use klaw::{Disabled, History, ReplayCx};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Connect,
	CreateStream,
	Publish,
	Play,
	/// `publish` on a stream the server never created.
	PublishElsewhere,
	CloseStream,
	DeleteStream,
	Media,
	/// The client announces a zero acknowledgement window.
	ZeroWindow,
	/// The client announces a one-byte acknowledgement window, so every read is due one.
	TinyWindow,
	/// The client shrinks its chunks to one byte, so each later message spans many.
	SmallChunks,
	/// The driver accepts the request.
	Accept,
	/// The driver rejects the request.
	Reject,
	/// The driver sends a frame and finishes the playback.
	Finish,
}

const EVENTS: [Event; 14] = [
	Event::Connect,
	Event::CreateStream,
	Event::Publish,
	Event::Play,
	Event::PublishElsewhere,
	Event::CloseStream,
	Event::DeleteStream,
	Event::Media,
	Event::ZeroWindow,
	Event::TinyWindow,
	Event::SmallChunks,
	Event::Accept,
	Event::Reject,
	Event::Finish,
];

impl Event {
	/// What the client sends, or `None` for what the driver does.
	fn op(self) -> Option<Op> {
		let mode = "live";
		Some(match self {
			Self::Connect => Op::Connect { app: "live" },
			Self::CreateStream => Op::CreateStream,
			Self::Publish => Op::Publish { stream: 1, mode },
			Self::Play => Op::Play { stream: 1, start: -2.0 },
			Self::PublishElsewhere => Op::Publish { stream: 2, mode },
			Self::CloseStream => Op::CloseStream { stream: 1 },
			Self::DeleteStream => Op::DeleteStream { stream: 1.0 },
			Self::Media => Op::Media {
				type_id: 9,
				stream: 1,
				length: 1,
			},
			Self::ZeroWindow => Op::Window(0),
			Self::TinyWindow => Op::Window(1),
			Self::SmallChunks => Op::ChunkSize(1),
			Self::Accept | Self::Reject | Self::Finish => return None,
		})
	}
}

/// The state holding the connection.
enum Role {
	Server(Server),
	Publish(Publish),
	Play(Play),
	Publisher(Publisher),
	Player(Player),
	Over(Over),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
	/// The client closed its stream.
	Ended,
	Failed,
	Rejected,
	Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
	Started,
	Connected,
	Created,
	Publishing,
	Playing,
	Over(Over),
}

/// What the client's messages bring about, whenever the driver answers.
struct Expected {
	stage: Stage,
	/// The name and transaction ID of each answer to a command.
	answers: Vec<(&'static str, u32)>,
	/// The timestamps of the media published.
	media: Vec<u32>,
}

impl Expected {
	/// The client sent `event`, as the command `id` or at `timestamp`.
	fn send(&mut self, event: Event, id: u32, timestamp: u32) {
		let (stage, answer) = match (self.stage, event) {
			(Stage::Over(_), _) => return,
			(Stage::Started, Event::Connect) => (Stage::Connected, Some("_result")),
			(_, Event::Connect) => (Stage::Over(Over::Failed), None),
			(Stage::Connected, Event::CreateStream) => (Stage::Created, Some("_result")),
			(Stage::Created, Event::Publish) => (Stage::Publishing, None),
			(Stage::Created, Event::Play) => (Stage::Playing, None),
			(stage, Event::CreateStream | Event::Publish | Event::Play | Event::PublishElsewhere) => {
				(stage, Some("_error"))
			}
			(Stage::Publishing | Stage::Playing, Event::CloseStream | Event::DeleteStream) => {
				(Stage::Over(Over::Ended), None)
			}
			(stage, _) => (stage, None),
		};
		if stage == Stage::Publishing && event == Event::Media {
			self.media.push(timestamp);
		}
		self.stage = stage;
		self.answers.extend(answer.map(|name| (name, id)));
	}
}

/// What a replay saw, and the first rule a step broke.
struct Seen {
	role: Option<Role>,
	client: Client,
	/// What the client sent and the server has not read.
	socket: Vec<u8>,
	replies: Replies,
	expected: Expected,
	/// The acknowledgement window the client announced last.
	window: u32,
	media: Vec<u32>,
	/// The status codes the driver's answers send.
	statuses: Vec<&'static str>,
	broken: Option<&'static str>,
}

impl Seen {
	fn new() -> Self {
		let mut seen = Self {
			role: Some(Role::Server(greeted())),
			// Transaction 0 is no command's own, so no command takes it.
			client: Client {
				timestamp: 1,
				..Client::default()
			},
			socket: Vec::new(),
			replies: Replies::default(),
			expected: Expected {
				stage: Stage::Started,
				answers: Vec::new(),
				media: Vec::new(),
			},
			window: 0,
			media: Vec::new(),
			statuses: Vec::new(),
			broken: None,
		};
		seen.pump(Duration::ZERO);
		seen
	}

	fn role(&self) -> &Role {
		self.role.as_ref().expect("a role holds the connection between steps")
	}

	fn require(&mut self, rule: &'static str, holds: bool) {
		if !holds {
			self.broken.get_or_insert(rule);
		}
	}

	fn step(&mut self, event: Event, now: Duration) -> Result<(), Disabled> {
		if matches!(self.role(), Role::Over(_)) {
			return Err(Disabled);
		}
		if let Some(op) = event.op() {
			let id = self.client.timestamp;
			self.socket.extend(self.client.encode(&op));
			self.expected.send(event, id, self.client.timestamp);
			if let Op::Window(size) = op {
				self.window = size;
			}
		} else {
			let role = self.role.take().expect("a role holds the connection between steps");
			self.role = Some(self.answer(event, role, now)?);
		}
		self.pump(now);
		self.check();
		Ok(())
	}

	/// An answer from the driver, which only a request or a playback takes.
	fn answer(&mut self, event: Event, role: Role, now: Duration) -> Result<Role, Disabled> {
		let (mut io, over) = match (event, role) {
			(Event::Accept, Role::Publish(publish)) => {
				self.statuses.push("NetStream.Publish.Start");
				return Ok(Role::Publisher(publish.accept(now).expect("the request stands")));
			}
			(Event::Accept, Role::Play(play)) => {
				self.statuses.extend(["NetStream.Play.Reset", "NetStream.Play.Start"]);
				return Ok(Role::Player(play.accept(now).expect("the request stands")));
			}
			(Event::Reject, Role::Publish(publish)) => (
				publish.reject("NetStream.Publish.Denied", "", now).unwrap(),
				Over::Rejected,
			),
			(Event::Reject, Role::Play(play)) => {
				(play.reject("NetStream.Play.Failed", "", now).unwrap(), Over::Rejected)
			}
			(Event::Finish, Role::Player(mut player)) => {
				self.statuses.push("NetStream.Play.Complete");
				player.send_video(FRAME, RtmpTimestamp::new(0)).unwrap();
				(player.finish(now).unwrap(), Over::Finished)
			}
			_ => return Err(Disabled),
		};
		self.replies.receive(&flush(&mut io));
		let last: Vec<_> = self.replies.messages.iter().rev().take(2).collect();
		let told = match (&last[..], over) {
			([(_, 1, RtmpMessage::Amf0Command { command_name, .. }), ..], Over::Rejected) => command_name == "_error",
			([_, (_, 1, RtmpMessage::VideoData { data })], _) => *data == FRAME,
			_ => false,
		};
		self.require("TheLastWordIsSent", told);
		Ok(Role::Over(over))
	}

	/// Runs the driver's loop until the server reads nothing more.
	fn pump(&mut self, now: Duration) {
		loop {
			let role = self.role.take().expect("a role holds the connection between steps");
			let mut role = self.poll(role, now);
			let io = match &mut role {
				Role::Server(server) => server.io(),
				Role::Publish(publish) => publish.io(),
				Role::Play(play) => play.io(),
				Role::Publisher(publisher) => publisher.io(),
				Role::Player(player) => player.io(),
				Role::Over(_) => {
					self.role = Some(role);
					return;
				}
			};
			io.assert_bounded();
			let acks = self.replies.acks.len();
			self.replies.receive(&flush(io));
			let reads = io.wants_read();
			if reads && !self.socket.is_empty() {
				io.read(&std::mem::take(&mut self.socket)).unwrap();
				self.role = Some(role);
			} else {
				self.role = Some(role);
				let acks = self.replies.acks.len() - acks;
				self.require("OneAckPerRead", acks <= usize::from(self.window == 1 || !reads));
				return;
			}
		}
	}

	/// Polls `role` until it has nothing more, returning what holds the connection after.
	fn poll(&mut self, role: Role, now: Duration) -> Role {
		let role = match role {
			Role::Server(server) => match server.poll_request(now) {
				Step::Pending(server) => return Role::Server(server),
				Step::Request(Request::Publish(publish)) => Role::Publish(publish),
				Step::Request(Request::Play(play)) => Role::Play(play),
				Step::Failed { mut io, error } => return self.failed(&mut io, &error),
			},
			role => role,
		};
		match role {
			Role::Publish(mut publish) => match publish.poll_closed(now) {
				Ok(false) => Role::Publish(publish),
				Ok(true) => {
					self.replies.receive(&flush(publish.io()));
					self.require(
						"NoneAcceptsTheWithdrawn",
						matches!(publish.accept(now), Err(Error::Closed)),
					);
					Role::Over(Over::Ended)
				}
				Err(error) => self.failed(publish.io(), &error),
			},
			Role::Play(mut play) => match play.poll_closed(now) {
				Ok(false) => Role::Play(play),
				Ok(true) => {
					self.replies.receive(&flush(play.io()));
					self.require(
						"NoneAcceptsTheWithdrawn",
						matches!(play.accept(now), Err(Error::Closed)),
					);
					Role::Over(Over::Ended)
				}
				Err(error) => self.failed(play.io(), &error),
			},
			Role::Publisher(mut publisher) => loop {
				match publisher.poll_message(now) {
					Ok(None) => break Role::Publisher(publisher),
					Ok(Some(Message::End)) => {
						self.replies.receive(&flush(publisher.io()));
						break Role::Over(Over::Ended);
					}
					Ok(Some(Message::Video { timestamp, .. })) => self.media.push(timestamp.value),
					Ok(Some(_)) => self.require("OnlyWhatWasSent", false),
					Err(error) => break self.failed(publisher.io(), &error),
				}
			},
			Role::Player(mut player) => match player.poll_closed(now) {
				Ok(false) => Role::Player(player),
				Ok(true) => {
					self.replies.receive(&flush(player.io()));
					Role::Over(Over::Ended)
				}
				Err(error) => self.failed(player.io(), &error),
			},
			role => role,
		}
	}

	fn failed(&mut self, io: &mut Io, error: &Error) -> Role {
		self.replies.receive(&flush(io));
		self.require("OnlyRepeatedConnectFails", matches!(error, Error::RepeatedConnect));
		Role::Over(Over::Failed)
	}

	/// Compares what came of the client's messages with what should.
	fn check(&mut self) {
		let command = |(_, stream, message): &(u32, u32, RtmpMessage)| match message {
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				additional_arguments,
				..
			} => Some((
				command_name.clone(),
				*transaction_id,
				*stream,
				additional_arguments.clone(),
			)),
			_ => None,
		};
		let commands: Vec<_> = self.replies.messages.iter().filter_map(command).collect();
		let answers: Vec<_> = commands
			.iter()
			.filter(|(_, id, ..)| *id != 0.0)
			.map(|(name, id, ..)| (&name[..], *id as u32))
			.collect();
		let statuses: Vec<_> = commands
			.iter()
			.filter(|(name, ..)| name == "onStatus")
			.map(|(_, _, stream, arguments)| match &arguments[..] {
				[Amf0Value::Object(status)] => match status.get("code") {
					Some(Amf0Value::Utf8String(code)) if *stream == 1 => &code[..],
					_ => "elsewhere",
				},
				_ => "malformed",
			})
			.collect();
		let told = statuses == self.statuses;

		let stage = match self.role() {
			Role::Server(_) => None,
			Role::Publish(_) | Role::Publisher(_) => Some(Stage::Publishing),
			Role::Play(_) | Role::Player(_) => Some(Stage::Playing),
			Role::Over(over) => Some(Stage::Over(*over)),
		};
		// Media a client sends before the answer holds back everything behind it.
		let held = match self.role() {
			Role::Publish(_) => !self.expected.media.is_empty(),
			Role::Over(over) => *over == Over::Rejected && !self.expected.media.is_empty(),
			_ => false,
		};
		let answered = match held {
			true => self.expected.answers.starts_with(&answers),
			false => self.expected.answers == answers,
		};
		let streamed = match self.role() {
			Role::Publisher(_) | Role::Over(Over::Failed) => self.media == self.expected.media,
			// A publish that ends before the driver accepts it published nothing.
			Role::Over(Over::Ended) => self.media == self.expected.media,
			_ => self.media.is_empty(),
		};
		let agreed = match (stage, self.expected.stage) {
			(None, expected) => matches!(expected, Stage::Started | Stage::Connected | Stage::Created),
			(Some(Stage::Over(Over::Rejected | Over::Finished)), _) => true,
			(Some(stage), expected) => held || stage == expected,
		};
		self.require("EveryCommandAnswered", answered);
		self.require("OneStatusPerAnswer", told);
		self.require("MediaInFull", streamed);
		self.require("StagesAgree", agreed);
	}
}

/// Every history that continues `start`.
struct Model {
	start: &'static [Event],
}

impl History for Model {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], seen: &Seen, out: &mut Vec<Event>) {
		if !matches!(seen.role(), Role::Over(_)) {
			out.extend(EVENTS);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Seen, Disabled> {
		let mut seen = Seen::new();
		for (index, event) in self.start.iter().chain(history).enumerate() {
			seen.step(*event, Duration::from_millis(index as u64 + 1))?;
			if let Some(rule) = seen.broken {
				cx.rule(Err(rule));
				break;
			}
		}
		Ok(seen)
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.broken.map_or(Ok(()), Err)
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		match seen.role() {
			Role::Over(_) => Ok(()),
			_ => Err("Wedged"),
		}
	}
}

const CREATED: &[Event] = &[Event::Connect, Event::CreateStream];
const PUBLISHING: &[Event] = &[Event::Connect, Event::CreateStream, Event::Publish, Event::Accept];
const PLAYING: &[Event] = &[Event::Connect, Event::CreateStream, Event::Play, Event::Accept];

/// Every four events after `start`, the driver's among them.
fn check(start: &'static [Event]) {
	klaw::history(Model { start })
		.up_to(4)
		.check()
		.unwrap_or_else(|error| panic!("after {start:?}: {error:?}"));
}

#[test]
fn a_new_connection_survives_any_client() {
	check(&[]);
}

#[test]
fn a_publish_survives_any_client() {
	check(PUBLISHING);
}

#[test]
fn a_playback_survives_any_client() {
	check(PLAYING);
}

/// Every four events after `createStream`, which reach every way a connection goes.
#[test]
fn a_request_survives_any_client() {
	let over = |want| move |_: &Model, seen: &Seen| matches!(seen.role(), Role::Over(over) if *over == want);
	klaw::history(Model { start: CREATED })
		.up_to(4)
		.cover("Publishing", |_, seen| {
			matches!(seen.role(), Role::Publisher(_)) && !seen.media.is_empty()
		})
		.cover("Playing", |_, seen| matches!(seen.role(), Role::Player(_)))
		.cover("Held", |_, seen| {
			matches!(seen.role(), Role::Publish(_)) && !seen.socket.is_empty()
		})
		.cover("Ended", over(Over::Ended))
		.cover("Failed", over(Over::Failed))
		.cover("Rejected", over(Over::Rejected))
		.cover("Finished", over(Over::Finished))
		.check()
		.unwrap();
}
