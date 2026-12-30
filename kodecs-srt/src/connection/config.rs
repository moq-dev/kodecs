use std::time::Duration;

use crate::{
	api,
	options::{Encryption, MAX_LATENCY, PacketCount, PacketSize},
	packet::Packet,
	settings::{ConnInitSettings, KeyMaterialRefreshSettings},
};

/// The largest IP packet either side sends, headers included, as libsrt's `SRTO_MSS` defaults to.
const MSS: PacketSize = PacketSize(1_500);
/// The most packets in flight, as libsrt's `SRTO_FC` defaults to.
const FLOW_WINDOW: PacketCount = PacketCount(25_600);
/// The largest payload [`MSS`] leaves room for.
const MAX_PAYLOAD: usize = (MSS.0 - Packet::HEADER_SIZE) as usize;
/// 32 full packets, libsrt's smallest receive buffer.
const MIN_BUFFER: usize = 32 * MAX_PAYLOAD;
/// What the flow window can carry.
const MAX_BUFFER: usize = (FLOW_WINDOW.0 * MSS.0) as usize;

/// What a connection asks of its peer and how much it buffers.
///
/// Starts from libsrt's defaults, and each setter refuses a value the connection can't use, so
/// a `Config` is always valid:
///
/// ```
/// # use std::time::Duration;
/// let config = kodecs_srt::Config::default().with_latency(Duration::from_millis(200))?;
/// # Ok::<(), kodecs_srt::ConfigError>(())
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
	latency: Duration,
	peer_latency: Duration,
	idle_timeout: Duration,
	max_payload: usize,
	buffer: usize,
	/// How often a side that sends changes its keys: libsrt's default, but in tests.
	key_refresh: KeyMaterialRefreshSettings,
}

/// A value a [`Config`] can't take.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
	/// The handshake carries a latency as 16-bit milliseconds.
	#[error("a latency of {0:?} is past the handshake's {MAX_LATENCY:?}")]
	Latency(Duration),
	/// Every peer would be idle at once.
	#[error("the idle timeout is zero")]
	IdleTimeout,
	/// A packet carries 1 to 1,456 bytes.
	#[error("a payload of {0} bytes is outside 1 to {MAX_PAYLOAD}")]
	MaxPayload(usize),
	/// From 32 full packets to what the flow window carries.
	#[error("a buffer of {0} bytes is outside {MIN_BUFFER} to {MAX_BUFFER}")]
	Buffer(usize),
}

impl Default for Config {
	fn default() -> Self {
		Self {
			latency: Duration::from_millis(120),
			peer_latency: Duration::from_millis(120),
			idle_timeout: Duration::from_secs(5),
			max_payload: 1_316,
			buffer: 8_192 * MAX_PAYLOAD,
			key_refresh: Default::default(),
		}
	}
}

impl Config {
	/// The least time between the peer sending media and [`poll_recv`](super::Connection::poll_recv)
	/// returning it, in whole milliseconds up to 65,535. The peer can ask for more. Defaults to
	/// 120 ms.
	pub fn with_latency(self, latency: Duration) -> Result<Self, ConfigError> {
		Ok(Self {
			latency: check_latency(latency)?,
			..self
		})
	}

	/// The least time the peer holds what we send, in whole milliseconds up to 65,535. The peer
	/// can hold it longer. Defaults to 120 ms.
	pub fn with_peer_latency(self, latency: Duration) -> Result<Self, ConfigError> {
		Ok(Self {
			peer_latency: check_latency(latency)?,
			..self
		})
	}

	/// How long the peer can stay silent before the connection gives up on it, and how long a
	/// [`Listener`](crate::Listener) holds a caller nobody answers. Defaults to 5 s.
	pub fn with_idle_timeout(self, idle_timeout: Duration) -> Result<Self, ConfigError> {
		if idle_timeout.is_zero() {
			return Err(ConfigError::IdleTimeout);
		}
		Ok(Self { idle_timeout, ..self })
	}

	/// The most bytes of media one packet carries, 1 to 1,456. Longer payloads are split.
	/// Defaults to 1,316, seven MPEG-TS packets.
	pub fn with_max_payload(self, max_payload: usize) -> Result<Self, ConfigError> {
		if !api::payload_fits(max_payload) {
			return Err(ConfigError::MaxPayload(max_payload));
		}
		Ok(Self { max_payload, ..self })
	}

	/// How many bytes to buffer in each direction, 46,592 to 38,400,000, counting every packet as
	/// full. Leave room for a whole keyframe on top of a latency's worth of media. Defaults to
	/// 8,192 packets.
	pub fn with_buffer(self, buffer: usize) -> Result<Self, ConfigError> {
		if api::buffer_packets(buffer).is_none() {
			return Err(ConfigError::Buffer(buffer));
		}
		Ok(Self { buffer, ..self })
	}

	/// Change the keys media is sent under every `period` packets, announcing the next ones
	/// `pre_announcement` packets ahead.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn with_key_refresh(self, period: usize, pre_announcement: usize) -> Self {
		let key_refresh = KeyMaterialRefreshSettings::new(period, pre_announcement).expect("a valid schedule");
		Self { key_refresh, ..self }
	}

	/// The handshake settings for one connection under `encryption`.
	pub(crate) fn settings(&self, encryption: Option<Encryption>) -> ConnInitSettings {
		let buffer = PacketCount(api::buffer_packets(self.buffer).expect("a valid buffer") as u64);
		ConnInitSettings {
			send_latency: self.peer_latency,
			recv_latency: self.latency,
			peer_idle_timeout: self.idle_timeout,
			recv_buffer_size: buffer,
			send_buffer_size: buffer,
			max_segment_size: MSS,
			max_payload_size: PacketSize(self.max_payload as u64),
			max_flow_size: FLOW_WINDOW,
			encryption,
			key_refresh: self.key_refresh.clone(),
		}
	}
}

fn check_latency(latency: Duration) -> Result<Duration, ConfigError> {
	if latency > MAX_LATENCY {
		return Err(ConfigError::Latency(latency));
	}
	Ok(latency)
}
