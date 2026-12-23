use super::{Command, Config, Connected, Message, Refusal, Status};
use crate::amf0::{Amf0Value, Properties, Value, Values};
use crate::capabilities::exact_u32;
use crate::io::Media;
use crate::messages::{self, MessagePayload, RtmpMessage, UserControlEvent};
use crate::time::RtmpTimestamp;
use crate::{Error, Io};
use std::collections::HashMap;
use std::mem;
use std::time::Duration;

/// The chunk size and window a client announces, which no server has needed changed.
const CHUNK_SIZE: u32 = 4096;
const WINDOW_ACK_SIZE: u32 = 2_500_000;
/// How much media a server may send ahead of a player, in milliseconds.
const BUFFER_LENGTH: u32 = 2000;
const FLASH_VERSION: &str = "WIN 23,0,0,207";

/// The client's side of the protocol until the server answers its request.
pub(super) struct Opening {
	pub(super) io: Io,
	/// What the client asks of its stream: [`Command::Publish`] or [`Command::Play`].
	request: Command,
	stream_key: String,
	state: State,
}

enum State {
	/// Holds the command object to connect with.
	Handshake(HashMap<String, Amf0Value>),
	/// Waiting for `connect`'s result.
	Connecting,
	/// Waiting for `createStream`'s result.
	Creating(Connected),
	/// Waiting for the answer to `publish` or `play` on the stream.
	Requesting(Connected, u32),
}

/// The server's answer.
pub(super) enum Outcome {
	Accepted(Accepted),
	Refused(Refusal),
}

#[expect(unnameable_types, reason = "only the sealed role trait names it")]
pub struct Accepted {
	pub(super) connected: Connected,
	pub(super) stream_id: u32,
	/// The stream's first message, when it came before the answer.
	pub(super) early: Option<Message>,
}

impl Opening {
	pub(super) fn new(config: Config, app: &str, request: Command, stream_key: &str, seed: [u8; 32]) -> Self {
		let mut properties = HashMap::from([
			("app".to_owned(), Amf0Value::Utf8String(app.to_owned())),
			("flashVer".to_owned(), Amf0Value::Utf8String(FLASH_VERSION.to_owned())),
			("objectEncoding".to_owned(), Amf0Value::Number(0.0)),
		]);
		if let Some(tc_url) = config.tc_url {
			properties.insert("tcUrl".to_owned(), Amf0Value::Utf8String(tc_url));
		}
		properties.extend(config.connect_properties);
		Self {
			io: Io::client(seed),
			request,
			stream_key: stream_key.to_owned(),
			state: State::Handshake(properties),
		}
	}

	/// Handles what the server sent up to its answer. A refusal or an error ends the connection.
	pub(super) fn poll(&mut self, now: Duration) -> Result<Option<Outcome>, Error> {
		let result = self.advance(now);
		if matches!(result, Ok(Some(Outcome::Refused(_))) | Err(_)) {
			self.io.end();
		}
		result
	}

	fn advance(&mut self, now: Duration) -> Result<Option<Outcome>, Error> {
		if !self.io.poll_handshake()? {
			return Ok(None);
		}
		let timestamp = RtmpTimestamp::from_elapsed(now);
		if let State::Handshake(properties) = &mut self.state {
			let properties = Amf0Value::Object(mem::take(properties));
			self.state = State::Connecting;
			self.send(Command::Connect, properties, vec![], timestamp, 0)?;
		}
		while let Some(payload) = self.io.next(now)? {
			if let Some(outcome) = self.handle(payload, timestamp)? {
				return Ok(Some(outcome));
			}
		}
		Ok(None)
	}

	/// The command the server has yet to answer.
	fn awaiting(&self) -> Command {
		match self.state {
			State::Handshake(_) | State::Connecting => Command::Connect,
			State::Creating(_) => Command::CreateStream,
			State::Requesting(..) => self.request,
		}
	}

	fn send(
		&mut self,
		command: Command,
		object: Amf0Value,
		arguments: Vec<Amf0Value>,
		timestamp: RtmpTimestamp,
		stream_id: u32,
	) -> Result<(), Error> {
		let message = RtmpMessage::command(&command.to_string(), transaction(command), object, arguments);
		self.io.reply(message, timestamp, stream_id)
	}

	fn handle(&mut self, payload: MessagePayload, timestamp: RtmpTimestamp) -> Result<Option<Outcome>, Error> {
		let awaiting = self.awaiting();
		let refused = |status: Status| {
			Ok(Some(Outcome::Refused(Refusal {
				command: awaiting,
				code: status.code,
				description: status.description,
			})))
		};
		match Input::read(&mut self.io, &payload, timestamp)? {
			Some(Input::Result { id, object, arguments }) if id == transaction(awaiting) => {
				self.succeed(object, arguments, timestamp)?;
				Ok(None)
			}
			Some(Input::Error(id, status)) if id == transaction(awaiting) => refused(status),
			// The connection asks for one thing at a time, so a failure is of that whatever stream
			// it names.
			Some(Input::Failure(status)) => refused(status),
			Some(Input::Status(status)) if Some(&status.code[..]) == start_code(awaiting) => Ok(self.accept(None)),
			Some(Input::Message(message)) if awaiting == Command::Play => match self.state {
				State::Requesting(_, stream_id) if stream_id == payload.message_stream_id => {
					Ok(self.accept(Some(message)))
				}
				_ => Ok(None),
			},
			_ => Ok(None),
		}
	}

	fn accept(&mut self, early: Option<Message>) -> Option<Outcome> {
		let State::Requesting(connected, stream_id) = &mut self.state else {
			return None;
		};
		Some(Outcome::Accepted(Accepted {
			connected: mem::take(connected),
			stream_id: *stream_id,
			early,
		}))
	}

	/// Goes on to the next command once the server answered `connect` or `createStream`.
	fn succeed(&mut self, object: Value<'_>, mut arguments: Values<'_>, timestamp: RtmpTimestamp) -> Result<(), Error> {
		match &mut self.state {
			State::Connecting => {
				self.state = State::Creating(Connected::parse(object));
				let connection = &mut self.io.connection;
				// A window already announced for the server's bandwidth limit stands.
				if connection.announced_window().is_none() {
					let window = connection.window_acknowledgement(WINDOW_ACK_SIZE, timestamp, false)?;
					self.io.queue_reply(&window)?;
				}
				let chunk_size = self
					.io
					.connection
					.serializer
					.set_max_chunk_size(CHUNK_SIZE, RtmpTimestamp::new(0))?;
				self.io.queue_reply(&chunk_size)?;
				self.send(Command::CreateStream, Amf0Value::Null, vec![], timestamp, 0)
			}
			State::Creating(connected) => {
				let stream_id = arguments.next().and_then(Value::get_number).and_then(exact_u32);
				let stream_id = stream_id.ok_or(Error::NoStreamId)?;
				self.state = State::Requesting(mem::take(connected), stream_id);
				let mut arguments = vec![Amf0Value::Utf8String(mem::take(&mut self.stream_key))];
				if self.request == Command::Publish {
					arguments.push(Amf0Value::Utf8String("live".to_owned()));
				} else {
					let buffer = RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
						stream_id,
						buffer_length: BUFFER_LENGTH,
					});
					self.io.reply(buffer, timestamp, 0)?;
				}
				self.send(self.request, Amf0Value::Null, arguments, timestamp, stream_id)
			}
			// `onStatus` answers a publish or play, not a result.
			State::Handshake(_) | State::Requesting(..) => Ok(()),
		}
	}
}

/// The transaction ID a command carries, and its answer echoes. RTMP gives `publish` and `play`
/// none of their own.
fn transaction(command: Command) -> f64 {
	match command {
		Command::Connect => 1.0,
		Command::CreateStream => 2.0,
		Command::Publish | Command::Play => 0.0,
	}
}

/// The status code that accepts a command, for those a status answers.
pub(super) fn start_code(command: Command) -> Option<&'static str> {
	match command {
		Command::Publish => Some("NetStream.Publish.Start"),
		Command::Play => Some("NetStream.Play.Start"),
		Command::Connect | Command::CreateStream => None,
	}
}

/// The connection once the server accepted its request.
pub(super) struct Stream {
	pub(super) io: Io,
	pub(super) id: u32,
	request: Command,
	/// The message that showed the server accepted the request, before any it still has to read.
	early: Option<Message>,
	/// The server completed the playback, which ends the connection.
	completed: bool,
}

impl Stream {
	pub(super) fn new(io: Io, request: Command, id: u32, early: Option<Message>) -> Self {
		Self {
			io,
			id,
			request,
			early,
			completed: false,
		}
	}

	/// The next message the server sent. `None` once nothing remains, or once the server
	/// completed the playback. An error ends the connection.
	pub(super) fn poll(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		if self.completed {
			return Ok(None);
		}
		let result = match self.early.take() {
			Some(message) => Ok(Some(message)),
			None => self.advance(now),
		};
		self.completed = matches!(result, Ok(Some(Message::End)));
		if self.completed || result.is_err() {
			self.io.end();
		}
		result
	}

	fn advance(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		let playing = self.request == Command::Play;
		let timestamp = RtmpTimestamp::from_elapsed(now);
		while let Some(payload) = self.io.next(now)? {
			return Ok(Some(match Input::read(&mut self.io, &payload, timestamp)? {
				// A server that repeats its answer changes nothing.
				Some(Input::Status(status)) if Some(&status.code[..]) == start_code(self.request) => continue,
				Some(Input::Status(status)) => Message::Status(status),
				Some(Input::Failure(status)) => return Err(status.into()),
				Some(Input::Error(id, status)) if id == transaction(self.request) => return Err(status.into()),
				Some(Input::Message(message)) if playing && payload.message_stream_id == self.id => message,
				_ => continue,
			}));
		}
		Ok(None)
	}
}

/// What one of the server's messages says, control messages aside.
enum Input<'a> {
	Result {
		id: f64,
		object: Value<'a>,
		arguments: Values<'a>,
	},
	/// The failure of the command with this transaction ID.
	Error(f64, Status),
	/// An `onStatus` that reports a failure.
	Failure(Status),
	/// Any other `onStatus`.
	Status(Status),
	/// Media, data, or the end of the playback, on the payload's stream.
	Message(Message),
}

impl<'a> Input<'a> {
	/// Reads `payload`, answering a control message on `io`. `None` for one that means nothing
	/// to a client.
	fn read(io: &mut Io, payload: &'a MessagePayload, now: RtmpTimestamp) -> Result<Option<Self>, Error> {
		let timestamp = payload.timestamp;
		match payload.type_id {
			// Raised undecoded, so a marker this crate cannot parse ends nothing.
			18 => {
				let data = payload.data.clone();
				// FMS, AMS, and Wowza complete with an `onPlayStatus` data message.
				let complete = Values::decode(&data).is_ok_and(is_complete);
				return Ok(Some(Self::Message(match complete {
					true => Message::End,
					false => Message::Data { data, timestamp },
				})));
			}
			// An AMF0 decode cannot tell this type's payload from AMF3.
			15 => return Ok(None),
			_ => {}
		}
		if let Some(messages::Command {
			name,
			transaction_id: id,
			object,
			arguments,
		}) = payload.command()?
		{
			return Ok(match name {
				"_result" => Some(Self::Result { id, object, arguments }),
				"_error" => {
					let status = arguments.into_iter().next().and_then(Value::get_object_properties);
					let field = |name| status.map(|status| field(status, name)).unwrap_or_default();
					let (code, description) = (field("code"), field("description"));
					Some(Self::Error(id, Status { code, description }))
				}
				"onStatus" => Some(Self::status(arguments)?),
				_ => None,
			});
		}
		Ok(io.media(payload, now)?.map(|media| {
			Self::Message(match media {
				Media::Audio(data) => Message::Audio { data, timestamp },
				Media::Video(data) => Message::Video { data, timestamp },
			})
		}))
	}

	/// Reads the arguments of an `onStatus`.
	fn status(mut arguments: Values<'_>) -> Result<Self, Error> {
		/// The words the failure codes of FMS and its imitators carry, and no other code does. Some
		/// send them without the `error` level.
		const FAILURES: [&str; 6] = ["Failed", "NotFound", "BadName", "Denied", "Rejected", "Unauthorized"];
		let properties = arguments.next().and_then(Value::get_object_properties);
		let properties = properties.ok_or(Error::NoStatusCode)?;
		let code = properties.get("code").and_then(Value::get_string);
		let code = code.ok_or(Error::NoStatusCode)?;
		let level = properties.get("level").and_then(Value::get_string);
		let status = Status {
			code: code.to_owned(),
			description: field(properties, "description"),
		};
		Ok(match code {
			_ if level == Some("error") || FAILURES.iter().any(|word| code.contains(word)) => Self::Failure(status),
			"NetStream.Play.Complete" => Self::Message(Message::End),
			_ => Self::Status(status),
		})
	}
}

/// Whether a data message's `values` report that the playback completed.
fn is_complete(mut values: Values<'_>) -> bool {
	matches!(
		(values.next(), values.next()),
		(Some(Value::Utf8String("onPlayStatus")), Some(Value::Object(status)))
			if matches!(status.get("code"), Some(Value::Utf8String("NetStream.Play.Complete")))
	)
}

/// A status object's string field, empty when absent.
fn field(status: Properties<'_>, name: &str) -> String {
	status
		.get(name)
		.and_then(Value::get_string)
		.unwrap_or_default()
		.to_owned()
}

impl From<Status> for Error {
	fn from(Status { code, description }: Status) -> Self {
		Self::Status { code, description }
	}
}
