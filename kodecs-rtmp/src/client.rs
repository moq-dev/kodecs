//! [`Client`] connects to a server and asks for one stream, sending the handshake, `connect`,
//! `createStream`, and the request itself. The server's acceptance hands the connection to a
//! [`Publisher`], which only sends, or a [`Player`], which only receives.
//!
//! Each state holds the connection's [`Io`], which orders its bytes. Poll a state after every
//! read, passing the monotonic time elapsed since the client was created. It stamps our commands,
//! in milliseconds modulo 2^32.
//!
//! ```
//! use kodecs_rtmp::client::{Config, Message, Player, Publisher, Role, Step};
//! use kodecs_rtmp::{Client, Io};
//! use std::io::{ErrorKind, IoSlice, Read, Write};
//! use std::time::Duration;
//!
//! type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
//!
//! fn flush(io: &mut Io, stream: &mut impl Write) -> std::io::Result<()> {
//!     while io.outgoing_len() != 0 {
//!         let mut slices = [IoSlice::new(&[]); 16];
//!         let n = io.outgoing_slices(&mut slices);
//!         match stream.write_vectored(&slices[..n]) {
//!             Ok(0) => return Err(ErrorKind::WriteZero.into()),
//!             Ok(written) => io.sent(written),
//!             Err(e) if e.kind() == ErrorKind::Interrupted => continue,
//!             Err(e) => return Err(e),
//!         }
//!     }
//!     Ok(())
//! }
//!
//! /// Writes what is due, then reads once. Returns whether the server is still there.
//! fn exchange(io: &mut Io, stream: &mut (impl Read + Write)) -> Result<bool> {
//!     flush(io, stream)?;
//!     let mut buffer = [0; 16 * 1024];
//!     let length = stream.read(&mut buffer)?;
//!     io.read(&buffer[..length])?;
//!     Ok(length != 0)
//! }
//!
//! /// Drives either request until the server answers it.
//! fn ready<R: Role>(
//!     mut client: Client<R>,
//!     stream: &mut (impl Read + Write),
//!     elapsed: impl Fn() -> Duration,
//! ) -> Result<R> {
//!     loop {
//!         client = match client.poll_ready(elapsed()) {
//!             Step::Pending(client) => client,
//!             Step::Ready(role) => return Ok(role),
//!             Step::Refused { mut io, refusal } => {
//!                 flush(&mut io, stream)?;
//!                 return Err(refusal.into());
//!             }
//!             Step::Failed { mut io, error } => {
//!                 flush(&mut io, stream)?;
//!                 return Err(error.into());
//!             }
//!         };
//!         if !exchange(client.io(), stream)? {
//!             return Err("the server hung up".into());
//!         }
//!     }
//! }
//!
//! fn play(mut stream: impl Read + Write, elapsed: impl Fn() -> Duration) -> Result<()> {
//!     let mut config = Config::default();
//!     config.tc_url = Some("rtmp://example.com/live".into());
//!     let client = Client::play(config, "live", "camera", rand::random());
//!     let mut player: Player = ready(client, &mut stream, &elapsed)?;
//!     loop {
//!         while let Some(message) = player.poll_message(elapsed())? {
//!             match message {
//!                 Message::Video { data, .. } => println!("{} bytes of video", data.len()),
//!                 Message::End => return Ok(()),
//!                 _ => {}
//!             }
//!         }
//!         if !exchange(player.io(), &mut stream)? {
//!             return Ok(());
//!         }
//!     }
//! }
//!
//! fn publish(mut stream: impl Read + Write, elapsed: impl Fn() -> Duration) -> Result<()> {
//!     let client = Client::publish(Config::default(), "live", "camera", rand::random());
//!     let publisher: Publisher = ready(client, &mut stream, &elapsed)?;
//!     // Queue media with `publisher.send_video` and `publisher.send_audio`, and keep reading.
//!     let mut io = publisher.finish(elapsed())?;
//!     flush(&mut io, &mut stream)?;
//!     Ok(())
//! }
//! ```

mod connected;
mod session;

#[cfg(test)]
pub(crate) mod test;

pub use self::connected::Connected;

use self::session::{Accepted, Opening, Outcome, Stream};
use crate::amf0::Amf0Value;
use crate::api::Frame;
#[cfg(test)]
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use crate::{Error, Io};
use bytes::Bytes;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

/// What a [`Client`] tells the server about itself.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct Config {
	/// The `tcUrl` to report: the URL dialed without the stream key, such as
	/// `rtmp://example.com/live`. Many servers refuse a client that sends none. Its query may
	/// carry a token, so `Debug` tells only whether there is a URL.
	pub tc_url: Option<String>,
	/// Properties for `connect`'s command object, such as the Enhanced RTMP `capsEx` and
	/// `fourCcList`. They replace the built-in `app`, `tcUrl`, `flashVer`, and
	/// `objectEncoding` where they collide. Properties that do not fit AMF0, nest containers
	/// deeper than 64 levels, or make a protocol reply exceed the queue limit fail the connection.
	/// Any value may carry a token, so `Debug` lists only the names.
	pub connect_properties: HashMap<String, Amf0Value>,
}

impl fmt::Debug for Config {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// Without a rest pattern, a new field has to decide whether it is a secret.
		let Self {
			tc_url,
			connect_properties,
		} = self;
		f.debug_struct("Config")
			.field("tc_url", &tc_url.as_ref().map(|_| format_args!("[redacted]")))
			.field("connect_properties", &connect_properties.keys())
			.finish()
	}
}

/// A connection whose server has not yet accepted its one request, to become an `R`: a
/// [`Publisher`] or a [`Player`].
pub struct Client<R> {
	opening: Opening,
	role: PhantomData<fn() -> R>,
}

/// What a [`Client`] became once polled.
#[must_use]
pub enum Step<R> {
	/// The server has not answered yet: write and read more, then poll again.
	Pending(Client<R>),
	/// The server accepted the request.
	Ready(R),
	/// The server refused the connection or the request. Send what `io` still holds, then close
	/// the connection.
	Refused {
		/// The replies to what the server sent before it refused.
		io: Io,
		/// What it refused, and why.
		refusal: Refusal,
	},
	/// The connection failed. Send what `io` still holds, then close the connection.
	Failed {
		/// The replies to what the server sent before the failure.
		io: Io,
		/// Why it failed.
		error: Error,
	},
}

/// The command a server refused, and the reason it gave.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the server refused {command}: {code}: {description}")]
#[non_exhaustive]
pub struct Refusal {
	/// What the server refused.
	pub command: Command,
	/// The status code, such as `NetStream.Publish.BadName`, or empty when it gave none.
	pub code: String,
	/// The human-readable reason, or empty when it gave none.
	pub description: String,
}

/// A command a [`Client`] sends on the way to its role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
	/// `connect`, which names the application.
	Connect,
	/// `createStream`, which asks for the stream to publish or play on.
	CreateStream,
	/// `publish`, which names the stream key.
	Publish,
	/// `play`, which names the stream key.
	Play,
}

impl fmt::Display for Command {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Connect => "connect",
			Self::CreateStream => "createStream",
			Self::Publish => "publish",
			Self::Play => "play",
		})
	}
}

mod sealed {
	use super::session::Accepted;
	use crate::Io;

	#[expect(unnameable_types, reason = "sealed trait prevents downstream implementations")]
	pub trait Sealed {
		fn start(io: Io, accepted: Accepted) -> Self;
	}
}

/// What a [`Client`] becomes once the server accepts its request: [`Publisher`] or [`Player`].
pub trait Role: sealed::Sealed {}

impl Client<Publisher> {
	/// Asks to publish a live stream as `stream_key` in the application `app`. The handshake's
	/// random bytes derive from `seed`, so pass fresh random bytes for each connection, or fixed
	/// ones to replay a test.
	pub fn publish(config: Config, app: &str, stream_key: &str, seed: [u8; 32]) -> Self {
		Self::new(Opening::new(config, app, Command::Publish, stream_key, seed))
	}
}

impl Client<Player> {
	/// Asks to play the stream `stream_key` in the application `app`: the live stream if there is
	/// one, else the recorded one. `seed` is as for [`publish`](Client::publish).
	pub fn play(config: Config, app: &str, stream_key: &str, seed: [u8; 32]) -> Self {
		Self::new(Opening::new(config, app, Command::Play, stream_key, seed))
	}
}

impl<R: Role> Client<R> {
	fn new(opening: Opening) -> Self {
		Self {
			opening,
			role: PhantomData,
		}
	}

	/// The connection's bytes, which open with our side of the handshake.
	pub fn io(&mut self) -> &mut Io {
		&mut self.opening.io
	}

	/// Handles what the server sent, up to its answer to the request.
	///
	/// What the server sent after its answer stays with the role, still to be polled. A player
	/// whose server sends the stream without answering first is ready too.
	pub fn poll_ready(mut self, now: Duration) -> Step<R> {
		match self.opening.poll(now) {
			Ok(None) => Step::Pending(self),
			Ok(Some(Outcome::Accepted(accepted))) => Step::Ready(R::start(self.opening.io, accepted)),
			Ok(Some(Outcome::Refused(refusal))) => Step::Refused {
				io: self.opening.io,
				refusal,
			},
			Err(error) => Step::Failed {
				io: self.opening.io,
				error,
			},
		}
	}
}

/// A status the server sent about the stream after accepting the request, other than a failure,
/// which ends the connection with [`Error::Status`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
	/// The status code, such as `NetStream.Play.Stop`.
	pub code: String,
	/// The human-readable description, or empty when it gave none.
	pub description: String,
}

/// A connection sending the one stream it publishes.
///
/// Everything sent is queued in [`io`](Self::io) with no limit, so for a server that reads slower
/// than the stream plays, check [`Io::outgoing_len`] before sending more.
pub struct Publisher {
	stream: Stream,
	connected: Connected,
}

impl Role for Publisher {}

impl sealed::Sealed for Publisher {
	fn start(io: Io, accepted: Accepted) -> Self {
		Self {
			stream: Stream::new(io, accepted.core, None),
			connected: accepted.connected,
		}
	}
}

impl Publisher {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.stream.io
	}

	/// What the server said when it accepted the connection.
	pub fn connected(&self) -> &Connected {
		&self.connected
	}

	/// Handles what the server sent, returning the next status it reports, or `None` until more
	/// is read. Fails with [`Error::Status`] once the server ends the publish.
	pub fn poll_status(&mut self, now: Duration) -> Result<Option<Status>, Error> {
		while let Some(message) = self.stream.poll(now)? {
			if let Message::Status(status) = message {
				return Ok(Some(status));
			}
		}
		Ok(None)
	}

	/// Queues a video message, whose `data` is an FLV video tag body.
	///
	/// Fails with [`Error::Ended`] once [`poll_status`](Self::poll_status) failed, and with
	/// [`Error::MessageTooLong`] past 16,777,215 bytes, which queues nothing.
	pub fn send_video(&mut self, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.send(Frame::Video, data, timestamp)
	}

	/// Queues an audio message, whose `data` is an FLV audio tag body. Fails as
	/// [`send_video`](Self::send_video) does.
	pub fn send_audio(&mut self, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.send(Frame::Audio, data, timestamp)
	}

	/// Queues a data message such as `@setDataFrame("onMetaData", ...)`, whose `data` is AMF0
	/// values from [`amf0::serialize`](crate::amf0::serialize) or relayed from another
	/// connection. Fails as [`send_video`](Self::send_video) does.
	pub fn send_data(&mut self, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.send(Frame::Data, data, timestamp)
	}

	fn send(&mut self, frame: Frame, data: Bytes, timestamp: RtmpTimestamp) -> Result<(), Error> {
		self.stream
			.io
			.send(frame, data, timestamp, Some(self.stream.core.stream()))
	}

	/// Tells the server the publish is over. Send what the returned [`Io`] still holds, then close
	/// the connection. Fails as [`send_video`](Self::send_video) does, or with
	/// [`Error::Limit`] when the final protocol reply would exceed the pending
	/// reply limit.
	pub fn finish(mut self, now: Duration) -> Result<Io, Error> {
		let now = RtmpTimestamp::from_elapsed(now).value;
		self.stream
			.io
			.core
			.finish(&self.stream.core, now)
			.map_err(|fault| self.stream.io.error(fault))?;
		Ok(self.stream.io)
	}
}

/// What a playing server sent.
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
	/// A data message, such as `onMetaData` or `onCuePoint`.
	Data {
		/// The AMF0 values as sent, not validated. Read them with
		/// [`Values::decode`](crate::amf0::Values::decode).
		data: Bytes,
		/// When it applies.
		timestamp: RtmpTimestamp,
	},
	/// A status, such as `NetStream.Play.Stop`.
	Status(Status),
	/// The server completed the playback. Nothing follows. A server may also just close its
	/// connection, which only the driver sees.
	End,
}

/// A connection receiving the one stream it plays.
pub struct Player {
	stream: Stream,
	connected: Connected,
}

impl Role for Player {}

impl sealed::Sealed for Player {
	fn start(io: Io, accepted: Accepted) -> Self {
		Self {
			stream: Stream::new(io, accepted.core, accepted.early),
			connected: accepted.connected,
		}
	}
}

impl Player {
	/// The connection's bytes.
	pub fn io(&mut self) -> &mut Io {
		&mut self.stream.io
	}

	/// What the server said when it accepted the connection.
	pub fn connected(&self) -> &Connected {
		&self.connected
	}

	/// The next message the server sent, or `None` until more is read. AMF3 data messages
	/// (type 15) are skipped. Fails with [`Error::Status`] once the server fails the playback.
	///
	/// A received payload owns its bytes with at most one header’s worth of extra storage.
	/// It can be retained or shared across viewers without copying.
	pub fn poll_message(&mut self, now: Duration) -> Result<Option<Message>, Error> {
		self.stream.poll(now)
	}
}
