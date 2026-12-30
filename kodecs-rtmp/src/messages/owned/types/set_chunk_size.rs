use crate::{messages::MessagePayload, time::RtmpTimestamp};
use bytes::Bytes;

#[test]
fn message_and_chunk_codecs_agree_on_the_size_range() {
	use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
	use crate::messages::RtmpMessage;

	for size in [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
		let valid = (1..=0x7fff_ffff).contains(&size);
		assert_eq!(
			RtmpMessage::SetChunkSize { size }
				.into_message_payload(RtmpTimestamp::new(0), 0)
				.is_ok(),
			valid
		);
		assert_eq!(
			MessagePayload {
				type_id: 1,
				data: Bytes::copy_from_slice(&size.to_be_bytes()),
				..MessagePayload::default()
			}
			.to_rtmp_message()
			.is_ok(),
			valid
		);
		assert_eq!(
			ChunkDeserializer::new().set_max_chunk_size(size as usize).is_ok(),
			valid
		);
		assert_eq!(
			ChunkSerializer::new()
				.set_max_chunk_size(size, RtmpTimestamp::new(0))
				.is_ok(),
			valid
		);
	}
}
