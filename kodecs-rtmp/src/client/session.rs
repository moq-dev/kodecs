use super::{Command, Config, Connected, Message, Refusal, Status};
use crate::amf0::connect_object;
use crate::api::{self, ClientEvent, ClientSession};
use crate::time::RtmpTimestamp;
use crate::{Error, Io};
use std::mem;
use std::time::Duration;

/// The client's side of the protocol until the server answers its request.
pub(super) struct Opening {
	pub(super) io: Io,
	core: ClientSession,
	app: Result<String, std::collections::TryReserveError>,
	config: Config,
	stream_key: Result<String, std::collections::TryReserveError>,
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

fn copy(text: &str) -> Result<String, std::collections::TryReserveError> {
	let mut owned = String::new();
	owned.try_reserve_exact(text.len())?;
	owned.push_str(text);
	Ok(owned)
}

impl Opening {
	pub(super) fn new(config: Config, app: &str, request: Command, stream_key: &str, seed: [u8; 32]) -> Self {
		Self {
			io: Io::client(seed),
			core: ClientSession::new(request == Command::Play),
			app: copy(app),
			config,
			stream_key: copy(stream_key),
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
		let now = RtmpTimestamp::from_elapsed(now).value;
		let key = self.stream_key.as_deref().map_err(|_| Error::OutOfMemory)?;
		while let Some(event) = self
			.io
			.core
			.poll_client(&mut self.core, key, now)
			.map_err(|fault| self.io.error(fault))?
		{
			match event {
				ClientEvent::Open => {
					let map = &self.config.connect_properties;
					let app = self.app.as_deref().map_err(|_| Error::OutOfMemory)?;
					let writer = api::begin_connect(
						map.len(),
						(!map.contains_key("app")).then_some(app),
						!map.contains_key("flashVer"),
						self.config.tc_url.as_deref().filter(|_| !map.contains_key("tcUrl")),
						!map.contains_key("objectEncoding"),
					);
					let data = connect_object(writer, map)?;
					self.io
						.core
						.connect(&mut self.core, &data, now)
						.map_err(|fault| self.io.error(fault))?;
					self.config.connect_properties = Default::default();
				}
				ClientEvent::Connected(info) => self.connected = Connected::from_info(info),
				ClientEvent::Refused(call, code, description) => {
					return Ok(Some(Outcome::Refused(Refusal {
						command: match call {
							api::Call::Connect => Command::Connect,
							api::Call::Create => Command::CreateStream,
							api::Call::Publish => Command::Publish,
							api::Call::Play => Command::Play,
						},
						code,
						description,
					})));
				}
				other => {
					let early = if matches!(other, ClientEvent::Accepted) {
						None
					} else {
						Some(message(&mut self.io, other)?)
					};
					return Ok(Some(Outcome::Accepted(Accepted {
						connected: mem::take(&mut self.connected),
						core: self.core,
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
		if let Some(message) = self.early.take() {
			return Ok(Some(message));
		}
		let now = RtmpTimestamp::from_elapsed(now).value;
		let result = self
			.io
			.core
			.poll_client(&mut self.core, "", now)
			.map_err(|fault| self.io.error(fault))
			.and_then(|event| event.map(|event| message(&mut self.io, event)).transpose());
		if result.is_err() {
			self.io.end();
		}
		result
	}
}

impl From<Status> for Error {
	fn from(Status { code, description }: Status) -> Self {
		Self::Status { code, description }
	}
}

#[inline]
fn message(io: &mut Io, event: ClientEvent) -> Result<Message, Error> {
	Ok(match event {
		ClientEvent::Failed(code, description) => return Err(Status { code, description }.into()),
		ClientEvent::Status(code, description) => Message::Status(Status { code, description }),
		ClientEvent::Media(frame, time) => {
			let timestamp = RtmpTimestamp::new(time);
			let data = io.payload()?;
			match frame {
				api::Frame::Audio => Message::Audio { data, timestamp },
				api::Frame::Video => Message::Video { data, timestamp },
				api::Frame::Data => Message::Data { data, timestamp },
			}
		}
		ClientEvent::End => Message::End,
		_ => unreachable!("established streams cannot reopen"),
	})
}
