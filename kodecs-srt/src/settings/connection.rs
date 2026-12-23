use std::time::Duration;

use crate::options::{Encryption, PacketCount, PacketSize};

use super::KeyMaterialRefreshSettings;

/// What a [`Config`](crate::Config) settles for one connection's handshake.
#[derive(Debug, Clone)]
pub(crate) struct ConnInitSettings {
	pub(crate) send_latency: Duration,
	pub(crate) recv_latency: Duration,
	pub(crate) peer_idle_timeout: Duration,
	/// Receive buffer size in packets
	pub(crate) recv_buffer_size: PacketCount,
	/// Size of the send buffer, in packets
	pub(crate) send_buffer_size: PacketCount,
	/// The MSS the handshake advertises: the largest IP packet, headers included, as libsrt's
	/// `SRTO_MSS`. The connection uses the smaller of its own and the peer's.
	pub(crate) max_segment_size: PacketSize,
	/// The largest payload this side puts in a data packet, if the MSS leaves room for it.
	pub(crate) max_payload_size: PacketSize,
	pub(crate) max_flow_size: PacketCount,
	/// The passphrase, if the connection is encrypted.
	pub(crate) encryption: Option<Encryption>,
	pub(crate) key_refresh: KeyMaterialRefreshSettings,
}

#[cfg(test)]
impl Default for ConnInitSettings {
	fn default() -> Self {
		crate::Config::default().settings(None)
	}
}
