use super::{Command, Config, Connected, Message, Refusal, Status};
use crate::amf0::{Amf0SerializationError, Amf0Value, serialize_value};
use crate::api::{self, ClientEvent, ClientSession};
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use crate::{Error, Io};
use std::collections::HashMap;
use std::mem;
use std::time::Duration;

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
			let mut connect = Vec::new();
			api::begin_connect(&mut connect).map_err(Amf0SerializationError::encode)?;
			serialize_value(&Amf0Value::Object(mem::take(&mut self.properties)), &mut connect)?;
			self.io
				.respond(|link, _| link.send(api::Reply::Command(&connect), timestamp.value, 0, false))?;
		}
		while let Some(payload) = self.io.next(now)? {
			match input(&mut self.core, &mut self.io, &self.stream_key, payload, timestamp)? {
				Input::Ignore => {}
				Input::Connected(connected) => self.connected = connected,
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
		let result = match self.early.take() {
			Some(message) => Ok(Some(message)),
			None if self.core.completed() => return Ok(None),
			None => self.advance(now),
		};
		if matches!(result, Ok(Some(Message::End)) | Err(_)) {
			self.io.end();
		}
		result
	}

	fn advance(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		let timestamp = RtmpTimestamp::from_elapsed(now);
		while let Some(payload) = self.io.next(now)? {
			match input(&mut self.core, &mut self.io, "", payload, timestamp)? {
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
	Connected(Connected),
	Refused(Refusal),
	Accepted,
	Message(Message),
}

impl From<Status> for Error {
	fn from(Status { code, description }: Status) -> Self {
		Self::Status { code, description }
	}
}

fn input(
	core: &mut ClientSession,
	io: &mut Io,
	stream_key: &str,
	payload: MessagePayload,
	now: RtmpTimestamp,
) -> Result<Input, Error> {
	let MessagePayload {
		timestamp,
		type_id,
		message_stream_id,
		data,
	} = payload;
	let event = io.answer(&data, |link, decoder| {
		core.receive(link, decoder, stream_key, type_id, message_stream_id, &data, now.value)
	})?;
	let status = |code: &str, description: &str| Status {
		code: code.to_owned(),
		description: description.to_owned(),
	};
	Ok(match event {
		ClientEvent::Nothing => Input::Ignore,
		ClientEvent::Dropped(index, length) => {
			io.dropped(index, length);
			Input::Ignore
		}
		ClientEvent::Connected(object) => {
			Input::Connected(Connected::parse(object).map_err(|error| Error::fault(api::Fault::Amf0(error), &[]))?)
		}
		ClientEvent::Accepted => Input::Accepted,
		ClientEvent::Refused(call, code, description) => Input::Refused(Refusal {
			command: match call {
				api::Call::Connect => Command::Connect,
				api::Call::Create => Command::CreateStream,
				api::Call::Publish => Command::Publish,
				api::Call::Play => Command::Play,
			},
			code: code.to_owned(),
			description: description.to_owned(),
		}),
		ClientEvent::Failed(code, description) => return Err(status(code, description).into()),
		ClientEvent::Status(code, description) => Input::Message(Message::Status(status(code, description))),
		ClientEvent::Audio => Input::Message(Message::Audio { data, timestamp }),
		ClientEvent::Video => Input::Message(Message::Video { data, timestamp }),
		ClientEvent::Data => Input::Message(Message::Data { data, timestamp }),
		ClientEvent::End => Input::Message(Message::End),
	})
}
