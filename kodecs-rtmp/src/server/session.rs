use super::{Config, Connect, Message, PlayOptions, PlayStart};
use crate::amf0::{Amf0SerializationError, Amf0Value, serialize_value};
use crate::api::{self, ServerEvent, ServerSession};
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use crate::{Error, Io, PublishMode};
use std::collections::HashMap;
use std::mem;
use std::time::Duration;

/// The server's side of the protocol, which every role drives and answers through.
pub(super) struct Session {
	pub(super) io: Io,
	pub(super) core: ServerSession,
	config: Config,
	connect: Option<Connect>,
}

/// What the client's input means to the role that holds the session.
pub(super) enum Event {
	/// Raised once, by a session no role holds yet.
	Requested(Requested),
	/// Raised only after `Requested`, whether or not that was a publish.
	Message(Message),
}

pub(super) struct Requested {
	pub(super) connect: Connect,
	pub(super) stream_key: String,
	pub(super) kind: Kind,
}

pub(super) enum Kind {
	Publish(PublishMode),
	Play(PlayOptions),
}

impl Session {
	pub(super) fn new(io: Io, config: Config) -> Self {
		Self {
			io,
			core: ServerSession::new(),
			config,
			connect: None,
		}
	}

	pub(super) fn closed(&self) -> bool {
		self.core.closed()
	}

	/// Handles what the client sent up to the next event. `None` once nothing remains, or once
	/// the client closed the stream. An error ends the connection.
	pub(super) fn poll(&mut self, now: Duration) -> Result<Option<Event>, Error> {
		if self.closed() {
			return Ok(None);
		}
		let result = self.advance(now);
		if result.is_err() {
			self.io.end();
		}
		result
	}

	fn advance(&mut self, now: Duration) -> Result<Option<Event>, Error> {
		if !self.io.poll_handshake()? {
			return Ok(None);
		}
		self.io.respond(|link, _| self.core.open(link))?;
		let timestamp = RtmpTimestamp::from_elapsed(now);
		while let Some(payload) = self.io.next(now)? {
			if let Some(event) = self.handle(payload, timestamp)? {
				return Ok(Some(event));
			}
		}
		Ok(None)
	}

	/// Refuses the request the role holds and ends the connection, saying nothing to a client
	/// that already withdrew it.
	pub(super) fn reject(mut self, code: &str, description: &str, now: Duration) -> Result<Io, Error> {
		if !self.closed() {
			let now = RtmpTimestamp::from_elapsed(now).value;
			self.io.respond(|link, _| api::refuse(link, code, description, now))?;
			self.io.end();
		}
		Ok(self.io)
	}

	fn handle(&mut self, payload: MessagePayload, now: RtmpTimestamp) -> Result<Option<Event>, Error> {
		let MessagePayload {
			timestamp,
			type_id,
			message_stream_id,
			data,
		} = payload;
		let event = self.io.answer(&data, |link, decoder| {
			self.core
				.receive(link, decoder, type_id, message_stream_id, &data, now.value)
		})?;
		let (key, kind) = match event {
			ServerEvent::Nothing => return Ok(None),
			ServerEvent::Dropped(index, length) => {
				self.io.dropped(index, length);
				return Ok(None);
			}
			ServerEvent::Connect(id, object) => {
				self.connect(id, object, now)?;
				return Ok(None);
			}
			ServerEvent::Audio => return Ok(Some(Event::Message(Message::Audio { data, timestamp }))),
			ServerEvent::Video => return Ok(Some(Event::Message(Message::Video { data, timestamp }))),
			ServerEvent::Data => return Ok(Some(Event::Message(Message::Data { data, timestamp }))),
			ServerEvent::End => {
				self.io.end();
				return Ok(Some(Event::Message(Message::End)));
			}
			ServerEvent::Publish(key, mode) => (
				key,
				Kind::Publish(match mode {
					api::Mode::Live => PublishMode::Live,
					api::Mode::Append => PublishMode::Append,
					api::Mode::Record => PublishMode::Record,
				}),
			),
			ServerEvent::Play(key, start, duration, reset) => {
				let seconds = |n: u32| Duration::from_secs(n.into());
				(
					key,
					Kind::Play(PlayOptions {
						start: match start {
							api::Start::Either => PlayStart::LiveOrRecorded,
							api::Start::Live => PlayStart::Live,
							api::Start::Recorded(n) => PlayStart::Recorded(seconds(n)),
						},
						duration: duration.map(seconds),
						reset,
					}),
				)
			}
		};
		let connect = self.connect.take().expect("one request follows a successful connect");
		Ok(Some(Event::Requested(Requested {
			connect,
			stream_key: key.to_owned(),
			kind,
		})))
	}

	/// Accepts `connect` with the application's own properties.
	fn connect(&mut self, id: u64, object: api::Value<'_>, now: RtmpTimestamp) -> Result<(), Error> {
		let connect = Connect::parse(object)
			.map_err(|error| Error::fault(api::Fault::Amf0(error), &[]))?
			.ok_or(Error::NoAppName)?;
		let mut properties = HashMap::from([
			("fmsVer".to_owned(), Amf0Value::Utf8String("FMS/3,0,1,1233".to_owned())),
			("capabilities".to_owned(), Amf0Value::Number(31.0)),
		]);
		properties.extend(mem::take(&mut self.config.connect_properties));
		let mut result = Vec::new();
		api::begin_command("_result", id, &mut result).map_err(Amf0SerializationError::encode)?;
		serialize_value(&Amf0Value::Object(properties), &mut result)?;
		api::connect_status(connect.object_encoding.to_bits(), &mut result).map_err(Amf0SerializationError::encode)?;
		self.connect = Some(connect);
		self.io
			.respond(|link, _| link.send(api::Reply::Command(&result), now.value, 0, false))
	}
}
