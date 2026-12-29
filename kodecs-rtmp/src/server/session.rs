use super::{Config, Connect, Message, PlayOptions, PlayStart};
use crate::amf0::Amf0Value;
use crate::api::{self, ServerAction, ServerSession};
use crate::io::Media;
use crate::messages::{Command, MessagePayload, PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::time::RtmpTimestamp;
use crate::{Error, Io, PublishMode};
use std::collections::HashMap;
use std::mem;
use std::time::Duration;

/// The chunk size and windows a server announces, which no client has needed changed.
const CHUNK_SIZE: u32 = 4096;
const WINDOW_ACK_SIZE: u32 = 1_073_741_824;
const PEER_BANDWIDTH: u32 = 2_500_000;
/// The bandwidth `onBWDone` reports, which some clients wait for before going on.
const BW_DONE: f64 = 8192.0;

/// The one message stream a connection may create.
pub(super) const STREAM: u32 = 1;

/// The server's side of the protocol, which every role drives and answers through.
pub(super) struct Session {
	pub(super) io: Io,
	core: ServerSession,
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
		if self.core.greet() {
			self.greet()?;
		}
		let timestamp = RtmpTimestamp::from_elapsed(now);
		while let Some(payload) = self.io.next(now)? {
			if let Some(event) = self.handle(payload, timestamp)? {
				return Ok(Some(event));
			}
		}
		Ok(None)
	}

	/// Announces our settings, stamped zero in full chunk headers.
	fn greet(&mut self) -> Result<(), Error> {
		let zero = RtmpTimestamp::new(0);
		let connection = &mut self.io.connection;
		let setup = [
			connection.serializer.set_max_chunk_size(CHUNK_SIZE, zero)?,
			connection.window_acknowledgement(WINDOW_ACK_SIZE, zero, true)?,
			connection.send(
				RtmpMessage::UserControl(UserControlEvent::StreamBegin(0)),
				zero,
				0,
				true,
			)?,
			connection.send(
				RtmpMessage::SetPeerBandwidth {
					size: PEER_BANDWIDTH,
					limit_type: PeerBandwidthLimitType::Dynamic,
				},
				zero,
				0,
				true,
			)?,
			connection.send(
				RtmpMessage::command("onBWDone", 0.0, Amf0Value::Null, vec![Amf0Value::Number(BW_DONE)]),
				zero,
				0,
				true,
			)?,
		];
		setup.into_iter().try_for_each(|packet| self.io.queue_reply(packet))
	}

	/// Queues an `onStatus` on the stream.
	pub(super) fn status(&mut self, which: api::Status, timestamp: RtmpTimestamp) -> Result<(), Error> {
		let (code, description) = api::status(which);
		let status = Amf0Value::Object(status_object("status", code, description));
		self.io.reply(
			RtmpMessage::command("onStatus", 0.0, Amf0Value::Null, vec![status]),
			timestamp,
			STREAM,
		)
	}

	/// Refuses the request the role holds and ends the connection, saying nothing to a client
	/// that already withdrew it.
	pub(super) fn reject(mut self, code: &str, description: &str, now: Duration) -> Result<Io, Error> {
		if !self.closed() {
			self.refuse(code, description, 0.0, STREAM, RtmpTimestamp::from_elapsed(now))?;
			self.io.end();
		}
		Ok(self.io)
	}

	fn handle(&mut self, payload: MessagePayload, timestamp: RtmpTimestamp) -> Result<Option<Event>, Error> {
		let streaming = self.core.streaming(payload.message_stream_id);
		match payload.type_id {
			// Raised undecoded, so a marker this crate cannot parse ends nothing.
			18 => {
				return Ok(streaming.then_some(Event::Message(Message::Data {
					data: payload.data,
					timestamp: payload.timestamp,
				})));
			}
			// An AMF0 decode cannot tell this type's payload from AMF3.
			15 => return Ok(None),
			_ => {}
		}
		if let Some(command) = payload.command()? {
			return self.command(payload.message_stream_id, command, timestamp);
		}
		let sent = payload.timestamp;
		let message = match self.io.media(&payload, timestamp)? {
			Some(Media::Audio(data)) => Message::Audio { data, timestamp: sent },
			Some(Media::Video(data)) => Message::Video { data, timestamp: sent },
			None => return Ok(None),
		};
		Ok(streaming.then_some(Event::Message(message)))
	}

	fn command(
		&mut self,
		stream_id: u32,
		command: Command<'_>,
		timestamp: RtmpTimestamp,
	) -> Result<Option<Event>, Error> {
		let action = self
			.core
			.handle(
				stream_id,
				command.name,
				command.transaction_id.to_bits(),
				command.arguments.wire(),
			)
			.expect("validated command arguments");
		let (key, kind) = match action {
			ServerAction::Ignore => return Ok(None),
			ServerAction::RepeatedConnect => return Err(Error::RepeatedConnect),
			ServerAction::Connect => {
				self.connect(command, timestamp)?;
				return Ok(None);
			}
			ServerAction::Created => {
				// Flash clients read the result only on stream zero.
				let id = vec![Amf0Value::Number(f64::from(STREAM))];
				self.io.reply(
					RtmpMessage::command("_result", command.transaction_id, Amf0Value::Null, id),
					timestamp,
					0,
				)?;
				return Ok(None);
			}
			ServerAction::Refuse(code, description, id, stream) => {
				self.refuse(code, description, f64::from_bits(id), stream, timestamp)?;
				return Ok(None);
			}
			ServerAction::End => {
				self.io.end();
				return Ok(Some(Event::Message(Message::End)));
			}
			ServerAction::Publish(key, mode) => (
				key,
				Kind::Publish(match mode {
					api::Mode::Live => PublishMode::Live,
					api::Mode::Append => PublishMode::Append,
					api::Mode::Record => PublishMode::Record,
				}),
			),
			ServerAction::Play(key, start, duration, reset) => {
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

	fn connect(&mut self, connect: Command<'_>, timestamp: RtmpTimestamp) -> Result<(), Error> {
		let transaction_id = connect.transaction_id;
		let connect = Connect::parse(connect.object)
			.map_err(|error| match error {
				crate::api::Amf0Error::OutOfMemory => Error::OutOfMemory,
				_ => unreachable!("validated AMF0 capability value"),
			})?
			.ok_or(Error::NoAppName)?;
		let mut properties = HashMap::from([
			("fmsVer".to_owned(), Amf0Value::Utf8String("FMS/3,0,1,1233".to_owned())),
			("capabilities".to_owned(), Amf0Value::Number(31.0)),
		]);
		properties.extend(mem::take(&mut self.config.connect_properties));
		let (code, description) = api::status(api::Status::Connect);
		let mut status = status_object("status", code, description);
		status.insert("objectEncoding".to_owned(), Amf0Value::Number(connect.object_encoding));
		self.connect = Some(connect);
		let result = RtmpMessage::command(
			"_result",
			transaction_id,
			Amf0Value::Object(properties),
			vec![Amf0Value::Object(status)],
		);
		self.io.reply(result, timestamp, 0)
	}

	fn refuse(
		&mut self,
		code: &str,
		description: &str,
		transaction_id: f64,
		stream_id: u32,
		timestamp: RtmpTimestamp,
	) -> Result<(), Error> {
		let status = Amf0Value::Object(status_object("error", code, description));
		let error = RtmpMessage::command("_error", transaction_id, Amf0Value::Null, vec![status]);
		self.io.reply(error, timestamp, stream_id)
	}
}

fn status_object(level: &str, code: &str, description: &str) -> HashMap<String, Amf0Value> {
	[("level", level), ("code", code), ("description", description)]
		.map(|(name, value)| (name.to_owned(), Amf0Value::Utf8String(value.to_owned())))
		.into()
}
