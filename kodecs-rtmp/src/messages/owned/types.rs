//! Adapt the Rust message representation to the native control codec.
use super::{PeerBandwidthLimitType as Limit, RtmpMessage, UserControlEvent as Event};
use crate::api::{Bandwidth, Control};
use crate::time::RtmpTimestamp;

impl RtmpMessage {
	pub(crate) fn control(&self) -> Option<Control> {
		Some(match self {
			Self::SetChunkSize { size } => Control::Chunk(*size),
			Self::Abort { stream_id } => Control::Abort(*stream_id),
			Self::Acknowledgement { sequence_number } => Control::Ack(*sequence_number),
			Self::WindowAcknowledgement { size } => Control::Window(*size),
			Self::SetPeerBandwidth { size, limit_type } => Control::Peer(
				*size,
				match limit_type {
					Limit::Hard => Bandwidth::Hard,
					Limit::Soft => Bandwidth::Soft,
					Limit::Dynamic => Bandwidth::Dynamic,
				},
			),
			Self::UserControl(event) => match *event {
				Event::StreamBegin(id) => Control::Begin(id),
				Event::StreamEof(id) => Control::Eof(id),
				Event::StreamDry(id) => Control::Dry(id),
				Event::SetBufferLength {
					stream_id,
					buffer_length,
				} => Control::Buffer(stream_id, buffer_length),
				Event::StreamIsRecorded(id) => Control::Recorded(id),
				Event::PingRequest(time) => Control::Ping(time.value),
				Event::PingResponse(time) => Control::Pong(time.value),
				Event::BufferEmpty(id) => Control::Empty(id),
				Event::BufferReady(id) => Control::Ready(id),
			},
			_ => return None,
		})
	}
}

impl From<Control> for RtmpMessage {
	fn from(control: Control) -> Self {
		Self::UserControl(match control {
			Control::Chunk(size) => return Self::SetChunkSize { size },
			Control::Abort(stream_id) => return Self::Abort { stream_id },
			Control::Ack(sequence_number) => return Self::Acknowledgement { sequence_number },
			Control::Window(size) => return Self::WindowAcknowledgement { size },
			Control::Peer(size, kind) => {
				return Self::SetPeerBandwidth {
					size,
					limit_type: match kind {
						Bandwidth::Hard => Limit::Hard,
						Bandwidth::Soft => Limit::Soft,
						Bandwidth::Dynamic => Limit::Dynamic,
					},
				};
			}
			Control::Begin(id) => Event::StreamBegin(id),
			Control::Eof(id) => Event::StreamEof(id),
			Control::Dry(id) => Event::StreamDry(id),
			Control::Buffer(stream_id, buffer_length) => Event::SetBufferLength {
				stream_id,
				buffer_length,
			},
			Control::Recorded(id) => Event::StreamIsRecorded(id),
			Control::Ping(time) => Event::PingRequest(RtmpTimestamp::new(time)),
			Control::Pong(time) => Event::PingResponse(RtmpTimestamp::new(time)),
			Control::Empty(id) => Event::BufferEmpty(id),
			Control::Ready(id) => Event::BufferReady(id),
		})
	}
}

#[cfg(test)]
mod set_chunk_size;
#[cfg(test)]
mod set_peer_bandwidth;
#[cfg(test)]
mod user_control;
