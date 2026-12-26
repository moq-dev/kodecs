//! Bounded `klaw::history` checks of the client's roles, each history replayed on fresh
//! connections: [`Model`] against a server that may answer anything in any order, and [`pair`]
//! against this crate's own server.

use super::*;
use crate::drive::Replies;
use crate::drive::client::Driven;
use klaw::{Disabled, History, ReplayCx};

mod pair;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	ConnectResult,
	ConnectError,
	/// `createStream`'s result, naming stream 1.
	StreamResult,
	StreamError,
	/// The status that accepts the request.
	Start,
	/// `_error` for the `publish` or `play`.
	RequestError,
	/// An `onStatus` that reports a failure.
	Failure,
	/// Any other `onStatus`.
	Status,
	/// `NetStream.Play.Complete` as an `onStatus`.
	Complete,
	/// `NetStream.Play.Complete` as an `onPlayStatus`.
	PlayStatus,
	Media,
	/// Media on a stream the client never asked for.
	MediaElsewhere,
	/// The server announces a zero acknowledgement window.
	ZeroWindow,
	/// The server announces a one-byte acknowledgement window, so every read is due one.
	TinyWindow,
	/// The server shrinks its chunks to one byte, so each later message spans many.
	SmallChunks,
	/// The driver sends a frame and finishes the publish.
	Finish,
}

const EVENTS: [Event; 16] = [
	Event::ConnectResult,
	Event::ConnectError,
	Event::StreamResult,
	Event::StreamError,
	Event::Start,
	Event::RequestError,
	Event::Failure,
	Event::Status,
	Event::Complete,
	Event::PlayStatus,
	Event::Media,
	Event::MediaElsewhere,
	Event::ZeroWindow,
	Event::TinyWindow,
	Event::SmallChunks,
	Event::Finish,
];

const CODE: &str = "NetStream.Failed";

impl Event {
	/// What the server sends, or `None` for what the driver does.
	fn op(self) -> Option<Op> {
		let error = |id| Op::Error { id, code: CODE };
		let status = |code| Op::Status {
			stream: 1,
			level: "status",
			code,
		};
		let media = |stream| Op::Media {
			type_id: 9,
			stream,
			length: 1,
		};
		Some(match self {
			Self::ConnectResult => RESULTS[0].clone(),
			Self::ConnectError => error(1.0),
			Self::StreamResult => RESULTS[1].clone(),
			Self::StreamError => error(2.0),
			Self::Start => Op::Start,
			Self::RequestError => error(0.0),
			Self::Failure => status(CODE),
			Self::Status => status("NetStream.Play.Stop"),
			Self::Complete => status("NetStream.Play.Complete"),
			Self::PlayStatus => Op::PlayStatus { stream: 1 },
			Self::Media => media(1),
			Self::MediaElsewhere => media(2),
			Self::ZeroWindow => Op::Window(0),
			Self::TinyWindow => Op::Window(1),
			Self::SmallChunks => Op::ChunkSize(1),
			Self::Finish => return None,
		})
	}
}

/// What the driver is handed, in brief.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Handed {
	Ready,
	Refused(Command),
	/// The timestamp of a video message.
	Media(u32),
	Status,
	End,
	Finished,
	Failed,
}

/// The command the server has yet to answer, or `None` once it accepted the request.
type Awaiting = Option<Command>;

/// What the server's messages bring about: what the driver is handed for `event`, and the
/// command awaiting its answer after.
fn expect(request: Command, awaiting: Awaiting, event: Event, timestamp: u32) -> (Vec<Handed>, Awaiting) {
	let playing = request == Command::Play;
	let requested = awaiting.is_none() || awaiting == Some(request);
	match event {
		Event::ConnectResult if awaiting == Some(Command::Connect) => (vec![], Some(Command::CreateStream)),
		Event::StreamResult if awaiting == Some(Command::CreateStream) => (vec![], Some(request)),
		Event::Start if awaiting == Some(request) => (vec![Handed::Ready], None),
		Event::Status if awaiting.is_none() => (vec![Handed::Status], None),
		// Anything on the stream accepts a playback.
		Event::Complete | Event::PlayStatus | Event::Media if playing && requested => {
			let ready = awaiting.map(|_| Handed::Ready);
			let message = match event {
				Event::Media => Handed::Media(timestamp),
				_ => Handed::End,
			};
			(ready.into_iter().chain([message]).collect(), None)
		}
		Event::ConnectError | Event::StreamError | Event::RequestError | Event::Failure => {
			let answers = match event {
				Event::ConnectError => awaiting == Some(Command::Connect),
				Event::StreamError => awaiting == Some(Command::CreateStream),
				Event::RequestError => requested,
				_ => true,
			};
			let failure = awaiting.map_or(Handed::Failed, Handed::Refused);
			(answers.then_some(failure).into_iter().collect(), awaiting)
		}
		_ => (vec![], awaiting),
	}
}

#[expect(clippy::large_enum_variant, reason = "a model holds one at a time")]
enum State<R> {
	Opening(Client<R>),
	Ready(R),
	Over,
}

/// Polls `state` until it has nothing more, handing `handed` what comes of it and `sent` the bytes
/// a connection that is over still holds.
fn poll<R: Driven>(mut state: State<R>, now: Duration, handed: &mut Vec<Handed>, sent: &mut Vec<u8>) -> State<R> {
	if let State::Opening(client) = state {
		state = match client.poll_ready(now) {
			Step::Pending(client) => return State::Opening(client),
			Step::Ready(role) => {
				handed.push(Handed::Ready);
				State::Ready(role)
			}
			Step::Refused { mut io, refusal } => {
				sent.extend(flush(&mut io));
				handed.push(Handed::Refused(refusal.command));
				return State::Over;
			}
			Step::Failed { mut io, .. } => {
				sent.extend(flush(&mut io));
				handed.push(Handed::Failed);
				return State::Over;
			}
		};
	}
	let State::Ready(mut role) = state else {
		return state;
	};
	loop {
		let message = match role.poll() {
			Ok(None) => return State::Ready(role),
			Ok(Some(Message::Video { timestamp, .. })) => Handed::Media(timestamp.value),
			Ok(Some(Message::Status(_))) => Handed::Status,
			// Our server opens a playback with data of its own.
			Ok(Some(Message::Data { .. })) => continue,
			Ok(Some(Message::Audio { .. })) => panic!("no audio was sent"),
			Ok(Some(Message::End)) => Handed::End,
			Err(_) => Handed::Failed,
		};
		let over = matches!(message, Handed::End | Handed::Failed);
		handed.push(message);
		if over {
			sent.extend(flush(role.io()));
			return State::Over;
		}
	}
}

/// A client past the handshake.
pub(super) fn greeted<R: Role>(mut client: Client<R>) -> Client<R> {
	client.opening.io = Io::greeted();
	client
}

/// What a replay saw, and what it should have.
struct Seen<R> {
	state: Option<State<R>>,
	peer: Peer,
	replies: Replies,
	handed: Vec<Handed>,
	expected: Vec<Handed>,
	awaiting: Awaiting,
	/// The acknowledgement window the server announced last.
	window: u32,
	acks_match: bool,
}

/// Every history that continues `start`.
struct Model<R> {
	request: Command,
	client: fn() -> Client<R>,
	start: &'static [Event],
}

impl<R: Driven> Model<R> {
	fn step(&self, seen: &mut Seen<R>, event: Event, now: Duration) -> Result<(), Disabled> {
		let mut sent = Vec::new();
		let state = match (seen.state.take().ok_or(Disabled)?, event.op()) {
			(State::Over, _) => return Err(Disabled),
			(State::Ready(role), None) => {
				let mut io = role.finish().map_err(|_| Disabled)?;
				seen.expected.push(Handed::Finished);
				seen.handed.push(Handed::Finished);
				sent.extend(flush(&mut io));
				State::Over
			}
			(State::Opening(_), None) => return Err(Disabled),
			(mut state, Some(op)) => {
				let bytes = seen.peer.encode(&op, self.request);
				let (handed, awaiting) = expect(self.request, seen.awaiting, event, seen.peer.timestamp);
				seen.expected.extend(handed);
				seen.awaiting = awaiting;
				if let Op::Window(size) = op {
					seen.window = size;
				}
				io(&mut state).read(&bytes).unwrap();
				state = poll(state, now, &mut seen.handed, &mut sent);
				if !matches!(state, State::Over) {
					let io = io(&mut state);
					io.assert_bounded();
					sent.extend(flush(io));
					assert!(io.wants_read(), "a client reads whatever is sent");
				}
				state
			}
		};
		let acks = seen.replies.acks.len();
		seen.replies.receive(&sent);
		let due = seen.window == 1 && !matches!(state, State::Over);
		seen.acks_match &= seen.replies.acks.len() - acks == usize::from(due);
		seen.state = Some(state);
		Ok(())
	}
}

fn io<R: Driven>(state: &mut State<R>) -> &mut Io {
	match state {
		State::Opening(client) => client.io(),
		State::Ready(role) => role.io(),
		State::Over => panic!("the connection is over"),
	}
}

impl<R: Driven> History for Model<R> {
	type Event = Event;
	type Observation = Seen<R>;

	fn events(&self, _: &[Event], seen: &Seen<R>, out: &mut Vec<Event>) {
		if !matches!(seen.state, Some(State::Over)) {
			out.extend(EVENTS);
		}
	}

	fn replay(&self, history: &[Event], _cx: &mut ReplayCx) -> Result<Seen<R>, Disabled> {
		let mut client = pending((self.client)().poll_ready(Duration::ZERO));
		let mut replies = Replies::default();
		replies.receive(&flush(client.io()));
		let mut seen = Seen {
			state: Some(State::Opening(client)),
			peer: Peer::default(),
			replies,
			handed: Vec::new(),
			expected: Vec::new(),
			awaiting: Some(Command::Connect),
			window: 0,
			acks_match: true,
		};
		for (index, event) in self.start.iter().chain(history).enumerate() {
			self.step(&mut seen, *event, Duration::from_millis(index as u64 + 1))?;
		}
		Ok(seen)
	}

	fn invariant(&self, seen: &Seen<R>) -> Result<(), &'static str> {
		if seen.handed != seen.expected {
			return Err("HandedWhatWasSent");
		}
		if !seen.acks_match {
			return Err("OneAckPerRead");
		}
		// Each command goes out once, in order, as its turn comes.
		let commands = ["connect", "createStream", &self.request.to_string(), "deleteStream"];
		let turns = match seen.awaiting {
			Some(Command::Connect) => 1,
			Some(Command::CreateStream) => 2,
			_ => 3 + usize::from(seen.handed.last() == Some(&Handed::Finished)),
		};
		let sent = seen
			.replies
			.messages
			.iter()
			.filter_map(|(_, _, message)| match message {
				RtmpMessage::Amf0Command { command_name, .. } => Some(&command_name[..]),
				_ => None,
			});
		if sent.eq(commands.into_iter().take(turns)) {
			Ok(())
		} else {
			Err("CommandsInOrder")
		}
	}

	fn quiet(&self, seen: &Seen<R>) -> Result<(), &'static str> {
		match seen.state {
			Some(State::Over) => Ok(()),
			_ => Err("Wedged"),
		}
	}
}

const REQUESTED: &[Event] = &[Event::ConnectResult, Event::StreamResult];
const STREAMING: &[Event] = &[Event::ConnectResult, Event::StreamResult, Event::Start];

fn publish() -> Client<Publisher> {
	greeted(Client::publish(config(), "live", "key", SEED))
}

fn play() -> Client<Player> {
	greeted(Client::play(config(), "live", "key", SEED))
}

/// Every four events after `start`, the driver's among them.
fn check<R: Driven>(request: Command, client: fn() -> Client<R>, start: &'static [Event]) {
	klaw::history(Model { request, client, start })
		.up_to(4)
		.check()
		.unwrap_or_else(|error| panic!("after {start:?}: {error:?}"));
}

#[test]
fn a_new_connection_survives_any_server() {
	check(Command::Play, play, &[]);
}

#[test]
fn a_publish_survives_any_server() {
	check(Command::Publish, publish, STREAMING);
}

#[test]
fn a_playback_survives_any_server() {
	check(Command::Play, play, STREAMING);
}

/// Every four events after the request, which reach every way a publish goes.
#[test]
fn a_publish_request_survives_any_server() {
	klaw::history(Model {
		request: Command::Publish,
		client: publish,
		start: REQUESTED,
	})
	.up_to(4)
	.cover("Refused", |_, seen| seen.handed == [Handed::Refused(Command::Publish)])
	.cover("Failed", |_, seen| seen.handed == [Handed::Ready, Handed::Failed])
	.cover("Finished", |_, seen| seen.handed == [Handed::Ready, Handed::Finished])
	.check()
	.unwrap();
}

/// Every four events after the request, which reach every way a playback goes.
#[test]
fn a_play_request_survives_any_server() {
	klaw::history(Model {
		request: Command::Play,
		client: play,
		start: REQUESTED,
	})
	.up_to(4)
	.cover("Refused", |_, seen| seen.handed == [Handed::Refused(Command::Play)])
	.cover("Early", |_, seen| {
		matches!(seen.handed[..], [Handed::Ready, Handed::Media(_), Handed::Media(_)])
	})
	.cover("Ended", |_, seen| seen.handed.last() == Some(&Handed::End))
	.cover("Failed", |_, seen| seen.handed == [Handed::Ready, Handed::Failed])
	.check()
	.unwrap();
}
