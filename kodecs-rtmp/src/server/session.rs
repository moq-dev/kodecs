use super::{Config, Connect, Message, PlayOptions, PlayStart};
use crate::amf0::connect_object;
use crate::api::{self, Decision, ServerEvent, ServerSession};
use crate::time::RtmpTimestamp;
use crate::{Error, Io, PublishMode};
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
	/// Media from an accepted publisher or the end of either stream.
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
		let result = self.advance(RtmpTimestamp::from_elapsed(now).value);
		if result.is_err() {
			self.io.end();
		}
		result
	}

	pub(super) fn decide(&mut self, decision: Decision<'_>, now: Duration) -> Result<(), Error> {
		self.io
			.core
			.decide(&mut self.core, decision, RtmpTimestamp::from_elapsed(now).value)
			.map_err(|fault| self.io.error(fault))
	}

	pub(super) fn reject(mut self, code: &str, description: &str, now: Duration) -> Result<Io, Error> {
		self.decide(Decision::Reject(code, description), now)?;
		Ok(self.io)
	}

	fn advance(&mut self, now: u32) -> Result<Option<Event>, Error> {
		while let Some(event) = self
			.io
			.core
			.poll_server(&mut self.core, now)
			.map_err(|fault| self.io.error(fault))?
		{
			let (key, kind) = match event {
				ServerEvent::Nothing => unreachable!("the core skips ignored messages"),
				ServerEvent::Connect(id, info) => {
					let map = &self.config.connect_properties;
					let writer = api::begin_result(
						id,
						map.len(),
						!map.contains_key("fmsVer"),
						!map.contains_key("capabilities"),
					);
					let data = connect_object(writer, map)?;
					self.io
						.core
						.result(&mut self.core, data, info.encoding, now)
						.map_err(|fault| self.io.error(fault))?;
					self.config.connect_properties = Default::default();
					self.connect = Some(Connect::from_info(info));
					continue;
				}
				ServerEvent::Media(frame, time) => {
					let timestamp = RtmpTimestamp::new(time);
					let data = self.io.payload()?;
					return Ok(Some(Event::Message(match frame {
						api::Frame::Audio => Message::Audio { data, timestamp },
						api::Frame::Video => Message::Video { data, timestamp },
						api::Frame::Data => Message::Data { data, timestamp },
					})));
				}
				ServerEvent::End => return Ok(Some(Event::Message(Message::End))),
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
			return Ok(Some(Event::Requested(Requested {
				connect,
				stream_key: key,
				kind,
			})));
		}
		Ok(None)
	}
}
