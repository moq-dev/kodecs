use super::*;

#[test]
fn negotiated_latency_matches_wire_milliseconds() {
	assert_eq!(wire_latency(Duration::from_micros(120_900)), Duration::from_millis(120));
}

/// An empty stream id sends no SID extension, whose empty block a peer would refuse.
#[test]
fn an_empty_stream_id_sends_no_extension() {
	let (HandshakeVsInfo::V5(info), _) =
		start_hsv5_initiation(ConnInitSettings::default(), Some(String::new()), Instant::ZERO, None)
	else {
		panic!("HSv5");
	};
	assert_eq!(info.sid, None);
}

/// The MSS is a whole IP packet, so a payload is the smaller MSS less the headers, and never
/// more than this side's own setting.
#[test]
fn the_payload_fits_the_smaller_mss() {
	let settings = ConnInitSettings::default();
	assert_eq!(settings.max_segment_size, PacketSize(1500));
	assert_eq!(payload_size(&settings, PacketSize(1500)), PacketSize(1316));
	assert_eq!(payload_size(&settings, PacketSize(9000)), PacketSize(1316));
	assert_eq!(segment_size(&settings, PacketSize(9000)), PacketSize(1500));
	// What libsrt sends a caller that advertised its payload size as the MSS.
	assert_eq!(payload_size(&settings, PacketSize(1316)), PacketSize(1272));
	assert_eq!(payload_size(&settings, MIN_PACKET_SIZE), PacketSize(32));
	let uncapped = ConnInitSettings {
		max_payload_size: PacketSize(0),
		..settings
	};
	assert_eq!(payload_size(&uncapped, PacketSize(1500)), PacketSize(1456));
}
