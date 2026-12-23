use super::{Config, Connect, Message, PlayOptions, PlayStart};
use crate::amf0::{Amf0Value, Value, Values};
use crate::messages::{Amf0Message, MessagePayload, PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::sessions::capabilities::exact_u32;
use crate::sessions::connection::CommonControl;
use crate::sessions::server::{create_error_packet, create_status_object};
use crate::sessions::{CodecError, PublishMode};
use crate::time::RtmpTimestamp;
use crate::{Error, Io};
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
	state: State,
	/// The client closed the stream, which ends the connection.
	pub(super) closed: bool,
}

enum State {
	Handshake(Config),
	/// Waiting for `connect`.
	Started(Config),
	/// Waiting for `createStream`.
	Connected(Connect),
	/// Waiting for `publish` or `play`.
	Created(Connect),
	/// A role holds the connection's one stream.
	Requested,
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
			state: State::Handshake(config),
			closed: false,
		}
	}

	/// Handles what the client sent up to the next event. `None` once nothing remains, or once
	/// the client closed the stream. An error ends the connection.
	pub(super) fn poll(&mut self, now: Duration) -> Result<Option<Event>, Error> {
		if self.closed {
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
		if let State::Handshake(config) = &mut self.state {
			let config = mem::take(config);
			self.state = State::Started(config);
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
				false,
			)?,
			connection.send(
				RtmpMessage::SetPeerBandwidth {
					size: PEER_BANDWIDTH,
					limit_type: PeerBandwidthLimitType::Dynamic,
				},
				zero,
				0,
				true,
				false,
			)?,
			connection.send(
				command("onBWDone", 0.0, Amf0Value::Null, vec![Amf0Value::Number(BW_DONE)]),
				zero,
				0,
				true,
				false,
			)?,
		];
		setup.iter().try_for_each(|packet| self.io.reply(packet))
	}

	/// Queues a message the client waits for.
	pub(super) fn reply(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		stream_id: u32,
	) -> Result<(), Error> {
		let packet = self.io.connection.send(message, timestamp, stream_id, false, false)?;
		self.io.reply(&packet)
	}

	/// Queues an `onStatus` on the stream.
	pub(super) fn status(&mut self, code: &str, description: &str, timestamp: RtmpTimestamp) -> Result<(), Error> {
		let status = Amf0Value::Object(create_status_object("status", code, description));
		self.reply(
			command("onStatus", 0.0, Amf0Value::Null, vec![status]),
			timestamp,
			STREAM,
		)
	}

	/// Refuses the request the role holds and ends the connection, saying nothing to a client
	/// that already withdrew it.
	pub(super) fn reject(mut self, code: &str, description: &str, now: Duration) -> Result<Io, Error> {
		if !self.closed {
			let timestamp = RtmpTimestamp::from_elapsed(now);
			let packet = create_error_packet(&mut self.io.connection, code, description, 0.0, STREAM, timestamp)?;
			self.io.reply(&packet)?;
			self.io.end();
		}
		Ok(self.io)
	}

	fn handle(&mut self, payload: MessagePayload, timestamp: RtmpTimestamp) -> Result<Option<Event>, Error> {
		let streaming = payload.message_stream_id == STREAM && matches!(self.state, State::Requested);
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
		// Data types 15 and 18 returned above, so only commands remain.
		if let Some(Amf0Message::Command {
			name,
			transaction_id,
			object,
			arguments,
		}) = payload.amf0().map_err(CodecError::from)?
		{
			return self.command(
				Command {
					stream_id: payload.message_stream_id,
					name,
					transaction_id,
					object,
					arguments,
				},
				timestamp,
			);
		}
		let message = payload.to_rtmp_message().map_err(CodecError::from)?;
		let message = match self.io.connection.handle_common(message, timestamp)? {
			CommonControl::Handled(Some(packet)) => {
				self.io.reply(&packet)?;
				return Ok(None);
			}
			CommonControl::Unhandled(RtmpMessage::AudioData { data }) => Message::Audio {
				data,
				timestamp: payload.timestamp,
			},
			CommonControl::Unhandled(RtmpMessage::VideoData { data }) => Message::Video {
				data,
				timestamp: payload.timestamp,
			},
			_ => return Ok(None),
		};
		Ok(streaming.then_some(Event::Message(message)))
	}

	fn command(&mut self, command: Command<'_>, timestamp: RtmpTimestamp) -> Result<Option<Event>, Error> {
		match command.name {
			"connect" => self.connect(command, timestamp)?,
			"createStream" => self.create_stream(command, timestamp)?,
			"publish" | "play" => return self.request(command, timestamp),
			// closeStream is sent on the stream it closes; deleteStream names it as an argument.
			"closeStream" => return self.close_stream(command.stream_id, timestamp),
			"deleteStream" => {
				if let Some(Value::Number(number)) = command.arguments.into_iter().next()
					&& let Some(stream_id) = exact_u32(number)
				{
					return self.close_stream(stream_id, timestamp);
				}
			}
			_ => {}
		}
		Ok(None)
	}

	/// Accepts every connect: what an application allows depends on the request that follows.
	fn connect(&mut self, connect: Command<'_>, timestamp: RtmpTimestamp) -> Result<(), Error> {
		let State::Started(config) = &mut self.state else {
			return Err(Error::RepeatedConnect);
		};
		let mut properties = HashMap::from([
			("fmsVer".to_owned(), Amf0Value::Utf8String("FMS/3,0,1,1233".to_owned())),
			("capabilities".to_owned(), Amf0Value::Number(31.0)),
		]);
		properties.extend(mem::take(&mut config.connect_properties));

		let transaction_id = connect.transaction_id;
		let connect = Connect::parse(connect.object).ok_or(Error::NoAppName)?;
		let description = format!("Successfully connected on app: {}", connect.app);
		let mut status = create_status_object("status", "NetConnection.Connect.Success", &description);
		status.insert("objectEncoding".to_owned(), Amf0Value::Number(connect.object_encoding));
		self.state = State::Connected(connect);
		let result = command(
			"_result",
			transaction_id,
			Amf0Value::Object(properties),
			vec![Amf0Value::Object(status)],
		);
		self.reply(result, timestamp, 0)
	}

	fn create_stream(&mut self, create: Command<'_>, timestamp: RtmpTimestamp) -> Result<(), Error> {
		match mem::replace(&mut self.state, State::Requested) {
			State::Connected(connect) => {
				self.state = State::Created(connect);
				let id = vec![Amf0Value::Number(f64::from(STREAM))];
				// Flash clients read the result only on stream 0.
				self.reply(
					command("_result", create.transaction_id, Amf0Value::Null, id),
					timestamp,
					0,
				)
			}
			state => {
				self.state = state;
				self.refuse(
					"NetConnection.Call.Failed",
					"one stream is allowed after connect",
					create.transaction_id,
					0,
					timestamp,
				)
			}
		}
	}

	/// Raises a valid `publish` or `play` on the created stream, and refuses any other.
	fn request(&mut self, mut request: Command<'_>, timestamp: RtmpTimestamp) -> Result<Option<Event>, Error> {
		match self.parse_request(&mut request) {
			Ok((stream_key, kind)) => {
				let State::Created(connect) = mem::replace(&mut self.state, State::Requested) else {
					unreachable!("a valid request needs a created stream");
				};
				Ok(Some(Event::Requested(Requested {
					connect,
					stream_key,
					kind,
				})))
			}
			Err((code, description)) => {
				self.refuse(code, description, request.transaction_id, request.stream_id, timestamp)?;
				Ok(None)
			}
		}
	}

	/// The stream key and options of a `publish` or `play`, or the status code and description
	/// that refuse it.
	fn parse_request(&self, request: &mut Command<'_>) -> Result<(String, Kind), (&'static str, &'static str)> {
		const PUBLISH: &str = "NetStream.Publish.Failed";
		const PLAY: &str = "NetStream.Play.Failed";
		let publish = request.name == "publish";
		let failed = if publish { PUBLISH } else { PLAY };

		let Some(Value::Utf8String(stream_key)) = request.arguments.next() else {
			return Err(match publish {
				true => ("NetStream.Publish.BadName", "Invalid publish arguments"),
				false => (PLAY, "Invalid play arguments"),
			});
		};
		match self.state {
			State::Created(_) if request.stream_id == STREAM => {}
			State::Handshake(_) | State::Started(_) if publish => {
				return Err((PUBLISH, "Can't publish before connecting"));
			}
			State::Handshake(_) | State::Started(_) => return Err((PLAY, "Can't play before connecting")),
			_ => return Err((failed, "create one stream before requesting publish or play")),
		}
		let kind = if publish {
			let Some(Value::Utf8String(mode)) = request.arguments.next() else {
				return Err((PUBLISH, "Invalid publish arguments"));
			};
			Kind::Publish(PublishMode::parse(mode).ok_or((PUBLISH, "Invalid publish mode given"))?)
		} else {
			Kind::Play(PlayOptions::parse(&mut request.arguments))
		};
		Ok((stream_key.to_owned(), kind))
	}

	/// Ends the connection when the client closes its stream: it carries one publish or one
	/// playback, never a replacement.
	fn close_stream(&mut self, stream_id: u32, timestamp: RtmpTimestamp) -> Result<Option<Event>, Error> {
		if stream_id != STREAM {
			return Ok(None);
		}
		match self.state {
			State::Requested => {
				self.closed = true;
				self.io.end();
				return Ok(Some(Event::Message(Message::End)));
			}
			State::Created(_) => self.refuse(
				"NetStream.Call.Failed",
				"stream has not started",
				0.0,
				stream_id,
				timestamp,
			)?,
			_ => {}
		}
		Ok(None)
	}

	fn refuse(
		&mut self,
		code: &str,
		description: &str,
		transaction_id: f64,
		stream_id: u32,
		timestamp: RtmpTimestamp,
	) -> Result<(), Error> {
		let connection = &mut self.io.connection;
		let packet = create_error_packet(connection, code, description, transaction_id, stream_id, timestamp)?;
		self.io.reply(&packet)
	}
}

/// An AMF0 command borrowed from the message that carried it.
struct Command<'a> {
	stream_id: u32,
	name: &'a str,
	transaction_id: f64,
	object: Value<'a>,
	arguments: Values<'a>,
}

impl PlayOptions {
	/// Reads the arguments after `play`'s stream key.
	fn parse(arguments: &mut Values<'_>) -> Self {
		let seconds = |number: f64| Duration::from_secs(u64::from(number as u32));
		Self {
			start: match arguments.next() {
				Some(Value::Number(-1.0)) => PlayStart::Live,
				Some(Value::Number(start)) if start >= 0.0 => PlayStart::Recorded(seconds(start)),
				_ => PlayStart::LiveOrRecorded,
			},
			duration: match arguments.next() {
				Some(Value::Number(duration)) if duration >= 0.0 => Some(seconds(duration)),
				_ => None,
			},
			reset: matches!(arguments.next(), Some(Value::Boolean(true))),
		}
	}
}

fn command(name: &str, transaction_id: f64, object: Amf0Value, arguments: Vec<Amf0Value>) -> RtmpMessage {
	RtmpMessage::Amf0Command {
		command_name: name.to_owned(),
		transaction_id,
		command_object: object,
		additional_arguments: arguments,
	}
}
