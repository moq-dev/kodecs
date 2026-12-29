use super::{Command, Config, Connected, Message, Refusal, Status};
use crate::amf0::Amf0Value;
use crate::api::{self, ClientAction, ClientSession};
use crate::io::Media;
use crate::messages::{MessagePayload, RtmpMessage, UserControlEvent};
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
	core: ClientSession,
	properties: HashMap<String, Amf0Value>,
	stream_key: String,
	connected: Connected,
}

/// The server's answer.
pub(super) enum Outcome {
	Accepted(Accepted),
	Refused(Refusal),
}

#[expect(unnameable_types, reason = "only the sealed role trait names it")]
pub struct Accepted {
	pub(super) connected: Connected,
	pub(super) core: ClientSession,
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
			core: ClientSession::new(request == Command::Play),
			stream_key: stream_key.to_owned(),
			properties,
			connected: Connected::default(),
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
		if self.core.greet() {
			let properties = Amf0Value::Object(mem::take(&mut self.properties));
			self.send(Command::Connect, properties, vec![], timestamp, 0)?;
		}
		while let Some(payload) = self.io.next(now)? {
			match input(&mut self.core, &mut self.io, payload, timestamp)? {
				Input::Ignore => {}
				Input::Create(connected) => {
					self.connected = connected;
					let connection = &mut self.io.connection;
					if connection.announced_window().is_none() {
						let window = connection.window_acknowledgement(WINDOW_ACK_SIZE, timestamp, false)?;
						self.io.queue_reply(window)?;
					}
					let size = self
						.io
						.connection
						.serializer
						.set_max_chunk_size(CHUNK_SIZE, RtmpTimestamp::new(0))?;
					self.io.queue_reply(size)?;
					self.send(Command::CreateStream, Amf0Value::Null, vec![], timestamp, 0)?;
				}
				Input::Request(stream_id, play) => {
					let mut args = vec![Amf0Value::Utf8String(mem::take(&mut self.stream_key))];
					let command = if play {
						let buffer = RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
							stream_id,
							buffer_length: BUFFER_LENGTH,
						});
						self.io.reply(buffer, timestamp, 0)?;
						Command::Play
					} else {
						args.push(Amf0Value::Utf8String("live".to_owned()));
						Command::Publish
					};
					self.send(command, Amf0Value::Null, args, timestamp, stream_id)?;
				}
				Input::Refused(refusal) => return Ok(Some(Outcome::Refused(refusal))),
				input_event @ (Input::Accepted | Input::Message(_)) => {
					let early = if let Input::Message(message) = input_event {
						Some(message)
					} else {
						None
					};
					return Ok(Some(Outcome::Accepted(Accepted {
						connected: mem::take(&mut self.connected),
						core: mem::replace(&mut self.core, ClientSession::new(false)),
						early,
					})));
				}
			}
		}
		Ok(None)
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
#[cfg(test)]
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
	pub(super) core: ClientSession,
	early: Option<Message>,
}

impl Stream {
	pub(super) fn new(io: Io, core: ClientSession, early: Option<Message>) -> Self {
		Self { io, core, early }
	}

	pub(super) fn poll(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		if self.core.completed() {
			return Ok(None);
		}
		let result = match self.early.take() {
			Some(message) => Ok(Some(message)),
			None => self.advance(now),
		};
		if matches!(result, Ok(Some(Message::End))) {
			self.core.finish();
			self.io.end();
		} else if result.is_err() {
			self.io.end();
		}
		result
	}

	fn advance(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		let timestamp = RtmpTimestamp::from_elapsed(now);
		while let Some(payload) = self.io.next(now)? {
			match input(&mut self.core, &mut self.io, payload, timestamp)? {
				Input::Message(message) => return Ok(Some(message)),
				Input::Ignore => {}
				_ => unreachable!("established streams cannot reopen"),
			}
		}
		Ok(None)
	}
}

enum Input {
	Ignore,
	Create(Connected),
	Request(u32, bool),
	Refused(Refusal),
	Accepted,
	Message(Message),
}

impl From<Status> for Error {
	fn from(Status { code, description }: Status) -> Self {
		Self::Status { code, description }
	}
}

fn input(core: &mut ClientSession, io: &mut Io, payload: MessagePayload, now: RtmpTimestamp) -> Result<Input, Error> {
	let timestamp = payload.timestamp;
	let stream = payload.message_stream_id;
	if payload.type_id == 15 {
		return Ok(Input::Ignore);
	}
	if payload.type_id == 18 {
		if !core.media(stream) {
			return Ok(Input::Ignore);
		}
		return Ok(Input::Message(if api::playback_end(&payload.data) {
			Message::End
		} else {
			Message::Data {
				data: payload.data,
				timestamp,
			}
		}));
	}
	if let Some(cmd) = payload.command()? {
		let action = core
			.handle(stream, cmd.name, cmd.transaction_id.to_bits(), cmd.arguments.wire())
			.expect("validated command arguments");
		return Ok(match action {
			ClientAction::Ignore => Input::Ignore,
			ClientAction::Create => Input::Create(Connected::parse(cmd.object).map_err(|error| match error {
				crate::api::Amf0Error::OutOfMemory => Error::OutOfMemory,
				_ => unreachable!("validated AMF0 capability value"),
			})?),
			ClientAction::NoStreamId => return Err(Error::NoStreamId),
			ClientAction::NoStatusCode => return Err(Error::NoStatusCode),
			ClientAction::Request(id, play) => Input::Request(id, play),
			ClientAction::Accepted => Input::Accepted,
			ClientAction::Refused(call, code, description) => Input::Refused(Refusal {
				command: match call {
					api::Call::Connect => Command::Connect,
					api::Call::Create => Command::CreateStream,
					api::Call::Publish => Command::Publish,
					api::Call::Play => Command::Play,
				},
				code: code.to_owned(),
				description: description.to_owned(),
			}),
			ClientAction::Failed(code, description) => {
				return Err(Error::Status {
					code: code.to_owned(),
					description: description.to_owned(),
				});
			}
			ClientAction::Status(code, description) => Input::Message(Message::Status(Status {
				code: code.to_owned(),
				description: description.to_owned(),
			})),
			ClientAction::End => Input::Message(Message::End),
		});
	}
	let Some(media) = io.media(&payload, now)? else {
		return Ok(Input::Ignore);
	};
	if !core.media(stream) {
		return Ok(Input::Ignore);
	}
	Ok(Input::Message(match media {
		Media::Audio(data) => Message::Audio { data, timestamp },
		Media::Video(data) => Message::Video { data, timestamp },
	}))
}
