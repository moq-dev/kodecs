use super::*;

#[test]
fn chunk_resource_failures_are_matchable_limits() {
	assert!(matches!(
		Error::from(ChunkDeserializationError::ChunkStreamLimit),
		Error::Limit(Limit::ChunkStreams)
	));
	assert!(matches!(
		Error::from(ChunkDeserializationError::AssemblyLimit),
		Error::Limit(Limit::IncompleteMessages)
	));
	assert!(matches!(
		Error::from(ChunkDeserializationError::InputLimit),
		Error::Limit(Limit::UndecodedInput)
	));
}

#[test]
fn unknown_amf_marker_is_unsupported() {
	let error = Error::from(MessageDeserializationError::Amf0DeserializationError(
		crate::amf0::Amf0DeserializationError::UnknownMarker { marker: 0x0b },
	));
	assert!(matches!(error, Error::Unsupported(Unsupported::Amf0Marker(0x0b))));

	let corrupt = Error::from(MessageDeserializationError::Amf0DeserializationError(
		crate::amf0::Amf0DeserializationError::UnknownMarker { marker: 0xff },
	));
	assert!(matches!(
		corrupt,
		Error::Malformed(source)
			if source.downcast_ref::<MessageDeserializationError>().is_some()
	));
}

#[test]
fn amf0_depth_is_a_limit() {
	let error = Error::from(MessageDeserializationError::Amf0DeserializationError(
		crate::amf0::Amf0DeserializationError::MaxDepthExceeded,
	));
	assert!(matches!(error, Error::Limit(Limit::Amf0Depth)));
}
