//! [`Server`] takes a client from its first byte to the one `publish` or `play` it asks for,
//! answering the handshake, `connect`, and `createStream` itself. Accepting the request hands
//! the connection to a [`Publisher`], which only receives, or a [`Player`], which only sends.
//!
//! Each state holds the connection's [`Io`], which orders its bytes. Poll a state after every
//! read, passing the monotonic time elapsed since the server was created. It stamps our replies,
//! in milliseconds modulo 2^32.
//!
//! ```
//! use kodecs_rtmp::server::{Config, Message, Request, Step};
//! use kodecs_rtmp::{Io, Server};
//! use std::io::{Read, Write};
//! use std::time::Duration;
//!
//! /// Writes what is due, then reads once. Returns whether the client is still there.
//! fn exchange(io: &mut Io, stream: &mut (impl Read + Write)) -> Result<bool, Box<dyn std::error::Error>> {
//!     stream.write_all(io.outgoing())?;
//!     io.sent(io.outgoing().len());
//!     let mut buffer = [0; 16 * 1024];
//!     let length = stream.read(&mut buffer)?;
//!     io.read(&buffer[..length])?;
//!     Ok(length != 0)
//! }
//!
//! fn serve(
//!     mut stream: impl Read + Write,
//!     elapsed: impl Fn() -> Duration,
//! ) -> Result<(), Box<dyn std::error::Error>> {
//!     let mut server = Server::new(Config::default(), rand::random());
//!     let request = loop {
//!         server = match server.poll_request(elapsed()) {
//!             Step::Pending(server) => server,
//!             Step::Request(request) => break request,
//!             Step::Failed { io, error } => {
//!                 stream.write_all(io.outgoing())?;
//!                 return Err(error.into());
//!             }
//!         };
//!         if !exchange(server.io(), &mut stream)? {
//!             return Ok(());
//!         }
//!     };
//!     match request {
//!         Request::Publish(publish) => {
//!             let mut publisher = publish.accept(elapsed())?;
//!             loop {
//!                 while let Some(message) = publisher.poll_message(elapsed())? {
//!                     match message {
//!                         Message::Video { data, timestamp } => println!("{timestamp:?}: {} bytes", data.len()),
//!                         Message::End => return Ok(()),
//!                         _ => {}
//!                     }
//!                 }
//!                 if !exchange(publisher.io(), &mut stream)? {
//!                     return Ok(());
//!                 }
//!             }
//!         }
//!         Request::Play(play) => {
//!             let io = play.reject("NetStream.Play.StreamNotFound", "nothing to play", elapsed())?;
//!             stream.write_all(io.outgoing())?;
//!             Ok(())
//!         }
//!     }
//! }
//! ```

mod connect;
mod session;

#[cfg(test)]
pub(crate) mod test;

pub use self::connect::Connect;

use self::session::{Event, Kind, STREAM, Session};
use crate::amf0::Amf0Value;
use crate::messages::{MessagePayload, RtmpMessage, UserControlEvent};
use crate::time::RtmpTimestamp;
use crate::{Error, Io, PublishMode};
use bytes::Bytes;
use std::collections::HashMap;
use std::time::Duration;

/// What a [`Server`] tells its clients about itself.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Config {
	/// Properties for the command object of `connect`'s result, such as the Enhanced RTMP
	/// `videoFourCcInfoMap`, `audioFourCcInfoMap`, and `capsEx`. They replace the built-in
	/// `fmsVer` and `capabilities` where they collide. One that does not fit AMF0 or makes the
	/// connect result exceed the protocol-reply queue limit fails every client's connect.
	pub connect_properties: HashMap<String, Amf0Value>,
}

/// A connection whose client has not asked to publish or play yet.
pub struct Server(Session);

/// What a [`Server`] became once polled.
#[must_use]
pub enum Step {
	/// The client asked for nothing yet: write and read more, then poll again.
	Pending(Server),
	/// The client asked to publish or play.
	Request(Request),
	/// The connection failed. Send what `io` still holds, then close the connection.
	Failed {
		/// The replies to what the client sent before the failure.
		io: Io,
		/// Why it failed.
		error: Error,
	},
}

impl Server {
	/// Serves a new connection. The handshake's random bytes derive from `seed`, so pass fresh
	/// random bytes for each connection, or fixed ones to replay a test.
	pub fn new(config: Config, seed: [u8; 32]) -> Self {
		Self(Session::new(Io::server(seed), config))
	}

	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.0.io
	}

	/// Handles what the client sent, up to its request to publish or play. Every connect is
	/// accepted: decide on the request, which carries it.
	///
	/// What the client sent after its request stays with it, still to be polled.
	pub fn poll_request(mut self, now: Duration) -> Step {
		loop {
			let requested = match self.0.poll(now) {
				Ok(Some(Event::Requested(requested))) => requested,
				Ok(Some(_)) => continue,
				Ok(None) => return Step::Pending(self),
				Err(error) => return Step::Failed { io: self.0.io, error },
			};
			let session = self.0;
			return Step::Request(match requested.kind {
				Kind::Publish(mode) => Request::Publish(Publish {
					session,
					connect: requested.connect,
					stream_key: requested.stream_key,
					mode,
					early: None,
				}),
				Kind::Play(options) => Request::Play(Play {
					session,
					connect: requested.connect,
					stream_key: requested.stream_key,
					options,
				}),
			});
		}
	}
}

/// What a client asked for, to accept or reject. Dropping it answers nothing.
pub enum Request {
	/// The client wants to send a stream.
	Publish(Publish),
	/// The client wants to receive a stream.
	Play(Play),
}

impl Request {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		match self {
			Self::Publish(publish) => publish.io(),
			Self::Play(play) => play.io(),
		}
	}

	/// What the client said when it connected.
	pub fn connect(&self) -> &Connect {
		match self {
			Self::Publish(publish) => publish.connect(),
			Self::Play(play) => play.connect(),
		}
	}

	/// The stream key the client named, which is often a credential.
	pub fn stream_key(&self) -> &str {
		match self {
			Self::Publish(publish) => publish.stream_key(),
			Self::Play(play) => play.stream_key(),
		}
	}
}

/// A client's request to publish.
///
/// While deciding, keep exchanging [`io`](Self::io) and polling
/// [`poll_closed`](Self::poll_closed) to learn that the client withdrew it.
pub struct Publish {
	session: Session,
	connect: Connect,
	stream_key: String,
	mode: PublishMode,
	/// The first message of a client that publishes before its request was accepted. Decoding
	/// stops behind it, so the client stalls instead of being buffered.
	early: Option<Message>,
}

impl Publish {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.session.io
	}

	/// What the client said when it connected.
	pub fn connect(&self) -> &Connect {
		&self.connect
	}

	/// The stream key the client named, which is often a credential.
	pub fn stream_key(&self) -> &str {
		&self.stream_key
	}

	/// How the client asked to publish.
	pub fn mode(&self) -> PublishMode {
		self.mode
	}

	/// Handles what the client sent since, returning whether it withdrew the request.
	///
	/// A client that sends media without waiting for an answer is read no further, so
	/// [`Io::wants_read`] stays false until the request is accepted. The [`Publisher`] then
	/// returns that media first, and only it shows a withdrawal behind the media.
	pub fn poll_closed(&mut self, now: Duration) -> Result<bool, Error> {
		while self.early.is_none()
			&& let Some(event) = self.session.poll(now)?
		{
			if let Event::Message(message) = event {
				self.early = Some(message);
			}
		}
		Ok(self.session.closed)
	}

	/// Tells the client to start publishing. Fails with [`Error::Closed`] once
	/// [`poll_closed`](Self::poll_closed) saw the request withdrawn.
	pub fn accept(mut self, now: Duration) -> Result<Publisher, Error> {
		if self.session.closed {
			return Err(Error::Closed);
		}
		let timestamp = RtmpTimestamp::from_elapsed(now);
		// User control messages travel on message stream 0 (RTMP 6.2).
		let begin = RtmpMessage::UserControl(UserControlEvent::StreamBegin(STREAM));
		self.session.io.reply(begin, timestamp, 0)?;
		let description = format!("Successfully started publishing on stream key {}", self.stream_key);
		self.session
			.status("NetStream.Publish.Start", &description, timestamp)?;
		Ok(Publisher {
			session: self.session,
			early: self.early,
		})
	}

	/// Refuses the request with a status `code`, such as `NetStream.Publish.Denied`, and a
	/// `description`. Send what the returned [`Io`] still holds, then close the connection.
	///
	/// A client that already withdrew the request is told nothing.
	pub fn reject(self, code: &str, description: &str, now: Duration) -> Result<Io, Error> {
		self.session.reject(code, description, now)
	}
}

/// A client's request to play.
///
/// While deciding, keep exchanging [`io`](Self::io) and polling
/// [`poll_closed`](Self::poll_closed) to learn that the client withdrew it.
pub struct Play {
	session: Session,
	connect: Connect,
	stream_key: String,
	options: PlayOptions,
}

/// How a client asked to play.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlayOptions {
	/// Where playback should start.
	pub start: PlayStart,
	/// How long to play, or `None` to play until the stream ends.
	pub duration: Option<Duration>,
	/// Whether to flush any previous playlist.
	pub reset: bool,
}

/// Where a client asked playback to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayStart {
	/// The live stream if there is one, else the recorded stream of that name.
	LiveOrRecorded,
	/// Only a live stream.
	Live,
	/// The recorded stream, this far in.
	Recorded(Duration),
}

impl Play {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.session.io
	}

	/// What the client said when it connected.
	pub fn connect(&self) -> &Connect {
		&self.connect
	}

	/// The stream key the client named, which is often a credential.
	pub fn stream_key(&self) -> &str {
		&self.stream_key
	}

	/// How the client asked to play.
	pub fn options(&self) -> &PlayOptions {
		&self.options
	}

	/// Handles what the client sent since, returning whether it withdrew the request.
	pub fn poll_closed(&mut self, now: Duration) -> Result<bool, Error> {
		poll_viewer(&mut self.session, now)
	}

	/// Tells the client that playback starts. Fails with [`Error::Closed`] once
	/// [`poll_closed`](Self::poll_closed) saw the request withdrawn.
	pub fn accept(mut self, now: Duration) -> Result<Player, Error> {
		if self.session.closed {
			return Err(Error::Closed);
		}
		let timestamp = RtmpTimestamp::from_elapsed(now);
		// The stream begins before its first status, and user control messages travel on
		// message stream 0 (RTMP 6.2 and 7.2.2.1).
		let begin = RtmpMessage::UserControl(UserControlEvent::StreamBegin(STREAM));
		self.session.io.reply(begin, timestamp, 0)?;
		self.session.status("NetStream.Play.Reset", "Reset stream", timestamp)?;
		let description = format!("Successfully started playback on stream key {}", self.stream_key);
		self.session.status("NetStream.Play.Start", &description, timestamp)?;
		let started = Amf0Value::Utf8String("NetStream.Data.Start".to_owned());
		for values in [
			vec![
				Amf0Value::Utf8String("|RtmpSampleAccess".to_owned()),
				Amf0Value::Boolean(false),
				Amf0Value::Boolean(false),
			],
			vec![
				Amf0Value::Utf8String("onStatus".to_owned()),
				Amf0Value::Object(HashMap::from([("code".to_owned(), started)])),
			],
		] {
			self.session
				.io
				.reply(RtmpMessage::Amf0Data { values }, timestamp, STREAM)?;
		}
		Ok(Player {
			session: self.session,
			stream_key: self.stream_key,
		})
	}

	/// Refuses the request with a status `code`, such as `NetStream.Play.StreamNotFound`, and
	/// a `description`. Send what the returned [`Io`] still holds, then close the connection.
	///
	/// A client that already withdrew the request is told nothing.
	pub fn reject(self, code: &str, description: &str, now: Duration) -> Result<Io, Error> {
		self.session.reject(code, description, now)
	}
}

/// What a publishing client sent.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Message {
	/// A video message.
	Video {
		/// The FLV video tag body, unparsed.
		data: Bytes,
		/// When it plays.
		timestamp: RtmpTimestamp,
	},
	/// An audio message.
	Audio {
		/// The FLV audio tag body, unparsed.
		data: Bytes,
		/// When it plays.
		timestamp: RtmpTimestamp,
	},
	/// A data message, such as `@setDataFrame("onMetaData", ...)` or `onCuePoint`.
	Data {
		/// The AMF0 values as sent, not validated. Read them with
		/// [`Values::decode`](crate::amf0::Values::decode).
		data: Bytes,
		/// When it applies.
		timestamp: RtmpTimestamp,
	},
	/// The client stopped publishing. Nothing follows. A client may also just close its
	/// connection, which only the driver sees.
	End,
}

/// A client sending the one stream it publishes.
pub struct Publisher {
	session: Session,
	early: Option<Message>,
}

impl Publisher {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.session.io
	}

	/// The next message the client sent, or `None` until more is read. AMF3 data messages
	/// (type 15) are skipped.
	///
	/// A message can share the memory of everything that was read with it, so copy the data of
	/// one kept past the next few reads.
	pub fn poll_message(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		if let Some(message) = self.early.take() {
			return Ok(Some(message));
		}
		while let Some(event) = self.session.poll(now)? {
			if let Event::Message(message) = event {
				return Ok(Some(message));
			}
		}
		Ok(None)
	}
}

/// A client receiving the one stream it plays.
///
/// Everything sent is queued in [`io`](Self::io) with no limit, so for a client that reads
/// slower than the stream plays, check how much [`Io::outgoing`] holds before sending more.
pub struct Player {
	session: Session,
	stream_key: String,
}

impl Player {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.session.io
	}

	/// Handles what the client sent, returning whether it stopped playing.
	pub fn poll_closed(&mut self, now: Duration) -> Result<bool, Error> {
		poll_viewer(&mut self.session, now)
	}

	/// Queues a video message, whose `data` is an FLV video tag body.
	///
	/// Fails with [`Error::Closed`] once [`poll_closed`](Self::poll_closed) saw the client stop,
	/// and with [`Error::MessageTooLong`] past 16,777,215 bytes, which queues nothing.
	pub fn send_video(&mut self, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.send(9, data, timestamp)
	}

	/// Queues an audio message, whose `data` is an FLV audio tag body. Fails as
	/// [`send_video`](Self::send_video) does.
	pub fn send_audio(&mut self, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.send(8, data, timestamp)
	}

	/// Queues a data message such as `onMetaData`, whose `data` is AMF0 values from
	/// [`amf0::serialize`](crate::amf0::serialize) or relayed from [`Message::Data`]. Fails as
	/// [`send_video`](Self::send_video) does.
	pub fn send_data(&mut self, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.send(18, data, timestamp)
	}

	fn send(&mut self, type_id: u8, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		if self.session.closed {
			return Err(Error::Closed);
		}
		self.session.io.send(&MessagePayload {
			timestamp,
			type_id,
			message_stream_id: STREAM,
			data,
		})
	}

	/// Tells the client the stream is complete. Send what the returned [`Io`] still holds, then
	/// close the connection.
	///
	/// A client that already stopped is told nothing.
	pub fn finish(mut self, now: Duration) -> Result<Io, Error> {
		if !self.session.closed {
			let description = format!("Stream playback is completed for {}", self.stream_key);
			let timestamp = RtmpTimestamp::from_elapsed(now);
			self.session
				.status("NetStream.Play.Complete", &description, timestamp)?;
			self.session.io.end();
		}
		Ok(self.session.io)
	}
}

/// Handles what a playing client sent, whose media means nothing, returning whether it closed
/// the stream.
fn poll_viewer(session: &mut Session, now: Duration) -> Result<bool, Error> {
	while session.poll(now)?.is_some() {}
	Ok(session.closed)
}
