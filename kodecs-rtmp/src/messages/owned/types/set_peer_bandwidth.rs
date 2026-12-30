use crate::messages::{PeerBandwidthLimitType, RtmpMessage};
use crate::{messages::MessagePayload, time::RtmpTimestamp};
use bytes::Bytes;

#[test]
fn limit_types_use_their_wire_values() {
	for (limit_type, byte) in [
		(PeerBandwidthLimitType::Hard, 0),
		(PeerBandwidthLimitType::Soft, 1),
		(PeerBandwidthLimitType::Dynamic, 2),
	] {
		let bytes = [0, 0, 2, 11, byte];
		assert_eq!(
			&RtmpMessage::SetPeerBandwidth {
				size: 523,
				limit_type: limit_type.clone()
			}
			.into_message_payload(RtmpTimestamp::new(0), 0)
			.unwrap()
			.data[..],
			&bytes
		);
		assert_eq!(
			MessagePayload {
				type_id: 6,
				data: Bytes::copy_from_slice(&bytes),
				..MessagePayload::default()
			}
			.to_rtmp_message()
			.unwrap(),
			RtmpMessage::SetPeerBandwidth { size: 523, limit_type }
		);
	}
}
