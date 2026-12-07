/*!
This module contains implemented session abstractions.

A session is a high level abstraction that makes it simple to create custom RTMP clients and
servers without having to worry about the exact flow of RTMP messages to perform specific
actions.  The session has it's own `ChunkSerializer` and `ChunkDeserializer` so consumers only
have to worry about bytes in and bytes/events out.

A single session represents a single peer in an RTMP connection, so if multiple connections are
being managed (in any direction) each connection should have its own, distinct, session instance.

It is also expected that a session has been created *after* handshaking has been completed.
*/

mod capabilities;
pub mod client;
mod connection;
pub mod server;

pub use self::capabilities::FourCcSupport;
pub use self::client::ClientSession;
pub use self::client::ClientSessionAny;
pub use self::client::ClientSessionConfig;
pub use self::client::ClientSessionError;
pub use self::client::ClientSessionEvent;
pub use self::client::ClientSessionResult;
pub use self::client::ClientState;

pub use self::connection::CodecError;
pub use self::server::PlayStartValue;
pub use self::server::PublishMode;
pub use self::server::ServerSession;
pub use self::server::ServerSessionAny;
pub use self::server::ServerSessionConfig;
pub use self::server::ServerSessionError;
pub use self::server::ServerSessionEvent;
pub use self::server::ServerSessionResult;
pub use self::server::ServerState;

use crate::amf0::{Amf0Value, Properties};
use std::collections::HashMap;

/// Contains the metadata information a stream may advertise on publishing
#[derive(Default, PartialEq, Debug, Clone)]
pub struct StreamMetadata {
	pub video_width: Option<u32>,
	pub video_height: Option<u32>,
	pub video_codec_id: Option<u32>,
	pub video_frame_rate: Option<f32>,
	pub video_bitrate_kbps: Option<u32>,
	pub audio_codec_id: Option<u32>,
	pub audio_bitrate_kbps: Option<u32>,
	pub audio_sample_rate: Option<u32>,
	pub audio_channels: Option<u32>,
	pub audio_is_stereo: Option<bool>,
	pub encoder: Option<String>,
}

impl StreamMetadata {
	/// Creates a new (and empty) metadata instance
	pub fn new() -> StreamMetadata {
		Self::default()
	}

	fn to_properties(&self) -> HashMap<String, Amf0Value> {
		let mut properties = HashMap::with_capacity(11);
		if let Some(x) = self.video_width {
			properties.insert("width".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.video_height {
			properties.insert("height".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.video_codec_id {
			properties.insert("videocodecid".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.video_frame_rate {
			properties.insert("framerate".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.video_bitrate_kbps {
			properties.insert("videodatarate".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.audio_codec_id {
			properties.insert("audiocodecid".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.audio_bitrate_kbps {
			properties.insert("audiodatarate".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.audio_sample_rate {
			properties.insert("audiosamplerate".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.audio_channels {
			properties.insert("audiochannels".to_string(), Amf0Value::Number(x as f64));
		}

		if let Some(x) = self.audio_is_stereo {
			properties.insert("stereo".to_string(), Amf0Value::Boolean(x));
		}

		if let Some(ref x) = self.encoder {
			properties.insert("encoder".to_string(), Amf0Value::Utf8String(x.clone()));
		}

		properties
	}

	/// Reads the borrowed properties and uses their values to set the metadata
	/// properties. The keys are based on standard metadata property names seen from existing
	/// RTMP encoders.
	pub fn apply_metadata_values(&mut self, properties: Properties<'_>) {
		for (key, value) in properties {
			match key {
				"width" => {
					if let Some(x) = value.get_number() {
						self.video_width = Some(x as u32)
					}
				}

				"height" => {
					if let Some(x) = value.get_number() {
						self.video_height = Some(x as u32)
					}
				}

				"videocodecid" => {
					if let Some(x) = value.get_number() {
						self.video_codec_id = Some(x as u32)
					}
				}

				"videodatarate" => {
					if let Some(x) = value.get_number() {
						self.video_bitrate_kbps = Some(x as u32)
					}
				}

				"framerate" => {
					if let Some(x) = value.get_number() {
						self.video_frame_rate = Some(x as f32)
					}
				}

				"audiocodecid" => {
					if let Some(x) = value.get_number() {
						self.audio_codec_id = Some(x as u32)
					}
				}

				"audiodatarate" => {
					if let Some(x) = value.get_number() {
						self.audio_bitrate_kbps = Some(x as u32)
					}
				}

				"audiosamplerate" => {
					if let Some(x) = value.get_number() {
						self.audio_sample_rate = Some(x as u32)
					}
				}

				"audiochannels" => {
					if let Some(x) = value.get_number() {
						self.audio_channels = Some(x as u32)
					}
				}

				"stereo" => {
					if let Some(x) = value.get_boolean() {
						self.audio_is_stereo = Some(x)
					}
				}

				"encoder" => {
					if let Some(x) = value.get_string() {
						self.encoder = Some(x.to_owned())
					}
				}

				_ => (),
			}
		}
	}
}
