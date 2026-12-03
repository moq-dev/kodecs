use super::*;
use crate::amf0::{self, Amf0Value};
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer, Packet};
use crate::messages::{MessagePayload, RtmpMessage, UserControlEvent};
use crate::sessions::FourCcSupport;
use bytes::Bytes;
use bytes::BytesMut;
use rand;
use std::collections::HashMap;

#[test]
fn new_session_and_successful_connect_creates_set_chunk_size_message() {
	let app_name = "test".to_string();
	let mut config = ClientSessionConfig::new();
	config.chunk_size = 1111;

	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect(app_name.clone(), &mut session, &mut serializer, &mut deserializer);

	assert_eq!(
		deserializer.get_max_chunk_size(),
		1111,
		"Incorrect deserializer default chunk size"
	);
}

#[test]
fn can_send_connect_request() {
	let app_name = "test".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut session = ClientSession::new(config.clone());

	let results = session
		.request_connection(app_name.clone(), Duration::from_millis(1501))
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![results]);

	assert_eq!(responses.len(), 1, "Expected 1 response");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.timestamp.value, 1501);
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(command_name, "connect".to_string(), "Unexpected command name");
			assert_ne!(transaction_id, 0.0, "Transaction id should not be zero");
			assert_eq!(additional_arguments.len(), 0, "Expected no additional arguments");

			match command_object {
				Amf0Value::Object(properties) => {
					assert_eq!(
						properties.get("app"),
						Some(&Amf0Value::Utf8String(app_name.clone())),
						"Unexpected app name"
					);
					assert_eq!(
						properties.get("objectEncoding"),
						Some(&Amf0Value::Number(0.0)),
						"Unexpected object encoding"
					);
					assert_eq!(
						properties.get("flashVer"),
						Some(&Amf0Value::Utf8String(config.flash_version.clone())),
						"Unexpected flash version"
					);
				}

				x => panic!(
					"Expected Amf0Value::Object for command object, instead received: {:?}",
					x
				),
			}
		}

		x => panic!("Expected Amf0Command, instead received: {:?}", x),
	}
}

#[test]
fn can_send_connect_request_with_tc_url() {
	let app_name = "test".to_string();
	let mut config = ClientSessionConfig::new();
	let tc_url = "rtmp://1.2.3.4:1935/app".to_string();
	config.tc_url = Some(tc_url.clone());

	let mut deserializer = ChunkDeserializer::new();
	let mut session = ClientSession::new(config.clone());

	let results = session.request_connection(app_name.clone(), Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![results]);

	assert_eq!(responses.len(), 1, "Expected 1 response");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(command_name, "connect".to_string(), "Unexpected command name");
			assert_ne!(transaction_id, 0.0, "Transaction id should not be zero");
			assert_eq!(additional_arguments.len(), 0, "Expected no additional arguments");

			match command_object {
				Amf0Value::Object(properties) => {
					assert_eq!(
						properties.get("app"),
						Some(&Amf0Value::Utf8String(app_name.clone())),
						"Unexpected app name"
					);
					assert_eq!(
						properties.get("objectEncoding"),
						Some(&Amf0Value::Number(0.0)),
						"Unexpected object encoding"
					);
					assert_eq!(
						properties.get("flashVer"),
						Some(&Amf0Value::Utf8String(config.flash_version.clone())),
						"Unexpected flash version"
					);
					assert_eq!(
						properties.get("tcUrl"),
						Some(&Amf0Value::Utf8String(tc_url.clone())),
						"Unexpected tcUrl"
					);
				}

				x => panic!(
					"Expected Amf0Value::Object for command object, instead received: {:?}",
					x
				),
			}
		}

		x => panic!("Expected Amf0Command, instead received: {:?}", x),
	}
}

#[test]
fn can_process_connect_success_response() {
	let app_name = "test".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	let results = session.request_connection(app_name.clone(), Duration::ZERO).unwrap();
	consume_results(&mut deserializer, vec![results]);

	let response = get_connect_success_response(&mut serializer);
	let results = session.handle_input(&response.bytes[..], Duration::ZERO).unwrap();
	let (_, events) = split_results(&mut deserializer, results);

	assert_eq!(
		events,
		[ClientSessionEvent::ConnectionRequestAccepted {
			caps_ex: 0,
			video_fourccs: None,
			audio_fourccs: None,
		}]
	);
}

#[test]
fn connect_result_capabilities_come_from_the_command_object() {
	let payload = RtmpMessage::Amf0Command {
		command_name: "_result".into(),
		transaction_id: 1.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![object([
			("capsEx", Amf0Value::Number(1.0)),
			("videoFourCcInfoMap", object([])),
		])],
	}
	.into_message_payload(RtmpTimestamp::new(0), 0)
	.unwrap();
	assert_connect_result(&payload, None, None);
}

#[test]
fn connect_result_distinguishes_absent_and_empty_fourcc_advertisements() {
	let absent = [Amf0Value::Null, Amf0Value::Undefined];
	let list = Amf0Value::StrictArray(vec![Amf0Value::Utf8String("hvc1".into())]);
	let supported = Some(FourCcSupport {
		any: false,
		fourccs: vec![*b"hvc1"],
	});
	assert_connect_properties(object([("fourCcList", list.clone())]), supported.clone(), None);
	for value in absent {
		assert_connect_properties(
			object([
				("videoFourCcInfoMap", value.clone()),
				("audioFourCcInfoMap", value.clone()),
				("fourCcList", value.clone()),
			]),
			None,
			None,
		);
		assert_connect_properties(
			object([("videoFourCcInfoMap", value), ("fourCcList", list.clone())]),
			supported.clone(),
			None,
		);
	}
	for map in [
		object([]),
		object([("hvc1", Amf0Value::Number(2.0)), ("av01", Amf0Value::Number(0.0))]),
	] {
		assert_connect_properties(
			object([
				("videoFourCcInfoMap", map.clone()),
				("audioFourCcInfoMap", map),
				("fourCcList", list.clone()),
			]),
			Some(FourCcSupport::default()),
			Some(FourCcSupport::default()),
		);
	}
}

#[test]
fn connect_result_uses_final_object_values() {
	for caps_ex in [
		Amf0Value::Number(-1.0),
		Amf0Value::Number(f64::NAN),
		Amf0Value::Boolean(true),
	] {
		use Amf0Value::Number;

		let mut data = amf0::serialize(&vec![Amf0Value::Utf8String("_result".into()), Number(1.0)]).unwrap();
		// Encode the objects directly so both levels can carry duplicate keys.
		data.extend_from_slice(b"\x03\x00\x06capsEx");
		data.extend(amf0::serialize(&vec![Number(3.0)]).unwrap());
		data.extend_from_slice(b"\x00\x06capsEx");
		data.extend(amf0::serialize(&vec![caps_ex]).unwrap());
		data.extend_from_slice(b"\x00\x12videoFourCcInfoMap\x03");
		for (name, value) in [
			("hvc1", Number(4.0)),
			("hvc1", Number(2.0)),
			("av01", Number(2.0)),
			("av01", Number(4.0)),
			("*", Number(4.0)),
			("*", Amf0Value::Null),
			("xyz", Number(4.0)),
			("abcde", Number(4.0)),
		] {
			data.extend_from_slice(&(name.len() as u16).to_be_bytes());
			data.extend_from_slice(name.as_bytes());
			data.extend(amf0::serialize(&vec![value]).unwrap());
		}
		data.extend_from_slice(b"\x00\x00\x09\x00\x00\x09");
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			type_id: 20,
			message_stream_id: 0,
			data: data.into(),
		};
		assert_connect_result(
			&payload,
			Some(FourCcSupport {
				any: false,
				fourccs: vec![*b"av01"],
			}),
			None,
		);
	}
}

fn object<const N: usize>(properties: [(&str, Amf0Value); N]) -> Amf0Value {
	Amf0Value::Object(
		properties
			.into_iter()
			.map(|(name, value)| (name.into(), value))
			.collect(),
	)
}

fn assert_connect_properties(
	command_object: Amf0Value,
	video_fourccs: Option<FourCcSupport>,
	audio_fourccs: Option<FourCcSupport>,
) {
	let payload = RtmpMessage::Amf0Command {
		command_name: "_result".into(),
		transaction_id: 1.0,
		command_object,
		additional_arguments: vec![],
	}
	.into_message_payload(RtmpTimestamp::new(0), 0)
	.unwrap();
	assert_connect_result(&payload, video_fourccs, audio_fourccs);
}

fn assert_connect_result(
	payload: &MessagePayload,
	video_fourccs: Option<FourCcSupport>,
	audio_fourccs: Option<FourCcSupport>,
) {
	let mut client = ClientSession::new(ClientSessionConfig::new());
	let mut deserializer = ChunkDeserializer::new();
	let request = client
		.request_connection("live".into(), Duration::from_millis(23))
		.unwrap();
	consume_results(&mut deserializer, vec![request]);
	let response = ChunkSerializer::new().serialize(payload, false, false).unwrap();
	let results = client.handle_input(&response.bytes, Duration::from_millis(57)).unwrap();
	let (responses, events) = split_results(&mut deserializer, results);
	assert!(matches!(
		responses.as_slice(),
		[
			(window, RtmpMessage::WindowAcknowledgement { .. }),
			(chunk_size, RtmpMessage::SetChunkSize { .. }),
		] if window.timestamp.value == 57 && chunk_size.timestamp.value == 0
	));
	assert_eq!(
		events,
		[ClientSessionEvent::ConnectionRequestAccepted {
			caps_ex: 0,
			video_fourccs,
			audio_fourccs,
		}]
	);
}

#[test]
fn event_raised_when_connect_request_rejected() {
	let app_name = "test".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	let results = session.request_connection(app_name.clone(), Duration::ZERO).unwrap();
	consume_results(&mut deserializer, vec![results]);

	let response = get_connect_error_response(&mut serializer);
	let results = session.handle_input(&response.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Expected one event returned");
	match events.remove(0) {
		ClientSessionEvent::ConnectionRequestRejected { code, description } => {
			assert_eq!(code, "NetConnection.Connect.Failed");
			assert_eq!(description, "hi");
		}

		x => panic!("Expected connection accepted event, instead received: {:?}", x),
	}
}

#[test]
fn error_thrown_when_connect_request_made_after_successful_connection() {
	let app_name = "test".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	let results = session.request_connection(app_name.clone(), Duration::ZERO).unwrap();
	consume_results(&mut deserializer, vec![results]);

	let response = get_connect_success_response(&mut serializer);
	let results = session.handle_input(&response.bytes[..], Duration::ZERO).unwrap();
	consume_results(&mut deserializer, results);

	let error = session
		.request_connection(app_name.clone(), Duration::ZERO)
		.unwrap_err();
	match error {
		ClientSessionError::CantConnectWhileAlreadyConnected => (),
		x => panic!("Expected CantConnectWhileAlreadyConnected, instead found {:?}", x),
	}
}

#[test]
fn successful_connect_request_sends_window_ack_size() {
	let app_name = "test".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	let results = session.request_connection(app_name.clone(), Duration::ZERO).unwrap();
	consume_results(&mut deserializer, vec![results]);

	let response = get_connect_success_response(&mut serializer);
	let results = session.handle_input(&response.bytes[..], Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 2, "Unexpected number of responses received");
	match responses.remove(0) {
		(payload, RtmpMessage::WindowAcknowledgement { size }) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(size, config.window_ack_size, "Unexpected message ack size");
		}

		(_, x) => panic!("Expected window ack message, instead found {:?}", x),
	}
	match responses.remove(0) {
		(_, RtmpMessage::SetChunkSize { size }) => {
			assert_eq!(size, config.chunk_size, "Unexpected chunk size");
		}

		(_, x) => panic!("Expected set chunk size message, instead found {:?}", x),
	}
}

#[test]
fn successful_play_request_workflow() {
	let app_name = "test".to_string();
	let stream_key = "test-key".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect(app_name.clone(), &mut session, &mut serializer, &mut deserializer);

	let result = session.request_playback(stream_key.clone(), Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	let transaction_id = match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected stream id");
			assert_eq!(command_name, "createStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				0,
				"Uenxpected number of additional arguments"
			);
			transaction_id
		}

		x => panic!("Unexpected response seen: {:?}", x),
	};

	let (created_stream_id, create_stream_response) =
		get_create_stream_success_response(transaction_id, &mut serializer);
	let results = session
		.handle_input(&create_stream_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 2, "Expected one response returned");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
				stream_id,
				buffer_length,
			}),
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(stream_id, created_stream_id, "Unexpected user control stream id");
			assert_eq!(
				buffer_length, config.playback_buffer_length_ms,
				"Unexpected playback buffer length"
			);
		}

		x => panic!("Expected set buffer length message, instead received: {:?}", x),
	}

	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(
				payload.message_stream_id, created_stream_id,
				"Unexpected message stream id"
			);
			assert_eq!(command_name, "play".to_string(), "Unexpected command name");
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				1,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Utf8String(stream_key.clone()),
				"Unexpected stream key"
			);
		}

		x => panic!("Expected play message, instead received: {:?}", x),
	};

	let play_response = get_play_success_response(&mut serializer, created_stream_id);
	let results = session.handle_input(&play_response.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Expected one event returned");
	match events.remove(0) {
		ClientSessionEvent::PlaybackRequestAccepted => (),
		x => panic!("Expected playback accepted event, instead received: {:?}", x),
	}
}

#[test]
fn active_play_session_raises_events_when_stream_metadata_changes() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_play_request(config, &mut session, &mut serializer, &mut deserializer);

	let mut properties = HashMap::new();
	properties.insert("width".to_string(), Amf0Value::Number(1920_f64));
	properties.insert("height".to_string(), Amf0Value::Number(1080_f64));
	properties.insert("videocodecid".to_string(), Amf0Value::Number(10.0));
	properties.insert("videodatarate".to_string(), Amf0Value::Number(1200_f64));
	properties.insert("framerate".to_string(), Amf0Value::Number(30_f64));
	properties.insert("audiocodecid".to_string(), Amf0Value::Number(7.0));
	properties.insert("audiodatarate".to_string(), Amf0Value::Number(96_f64));
	properties.insert("audiosamplerate".to_string(), Amf0Value::Number(48000_f64));
	properties.insert("audiosamplesize".to_string(), Amf0Value::Number(16_f64));
	properties.insert("audiochannels".to_string(), Amf0Value::Number(2_f64));
	properties.insert("stereo".to_string(), Amf0Value::Boolean(true));
	properties.insert("encoder".to_string(), Amf0Value::Utf8String("Test Encoder".to_string()));

	let message = RtmpMessage::Amf0Data {
		values: vec![
			Amf0Value::Utf8String("onMetaData".to_string()),
			Amf0Value::Object(properties),
		],
	};

	let payload = message.into_message_payload(RtmpTimestamp::new(0), stream_id).unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events received");
	match events.remove(0) {
		ClientSessionEvent::StreamMetadataReceived { metadata } => {
			assert_eq!(metadata.video_width, Some(1920), "Unexpected video width");
			assert_eq!(metadata.video_height, Some(1080), "Unexpected video height");
			assert_eq!(metadata.video_codec_id, Some(10), "Unexpected video codec");
			assert_eq!(metadata.video_frame_rate, Some(30_f32), "Unexpected framerate");
			assert_eq!(metadata.video_bitrate_kbps, Some(1200), "Unexpected video bitrate");
			assert_eq!(metadata.audio_codec_id, Some(7), "Unexpected audio codec");
			assert_eq!(metadata.audio_bitrate_kbps, Some(96), "Unexpected audio bitrate");
			assert_eq!(metadata.audio_sample_rate, Some(48000), "Unexpected audio sample rate");
			assert_eq!(metadata.audio_channels, Some(2), "Unexpected audio channels");
			assert_eq!(metadata.audio_is_stereo, Some(true), "Unexpected audio is stereo value");
			assert_eq!(
				metadata.encoder,
				Some("Test Encoder".to_string()),
				"Unexpected encoder value"
			);
		}

		x => panic!("Expected stream metadata received event, instead received: {:?}", x),
	}
}

#[test]
fn active_play_session_raises_events_when_video_data_received() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_play_request(config, &mut session, &mut serializer, &mut deserializer);

	let video_data = Bytes::from(vec![1, 2, 3, 4, 5]);
	let message = RtmpMessage::VideoData {
		data: video_data.clone(),
	};
	let payload = message
		.into_message_payload(RtmpTimestamp::new(1234), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events received");
	match events.remove(0) {
		ClientSessionEvent::VideoDataReceived { data, timestamp } => {
			assert_eq!(timestamp, RtmpTimestamp::new(1234), "Unexpected timestamp");
			assert_eq!(&data[..], &video_data[..], "Unexpected video data");
		}

		x => panic!("Expected video data received event, instead received: {:?}", x),
	}
}

/// The server's SetChunkSize applies to the chunks after it in the same read, as servers send
/// one before media longer than the default 128-byte chunk.
#[test]
fn a_server_chunk_size_applies_within_the_read() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());
	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_play_request(config, &mut session, &mut serializer, &mut deserializer);

	let mut input = BytesMut::from(
		&serializer
			.set_max_chunk_size(4096, RtmpTimestamp::new(0))
			.unwrap()
			.bytes[..],
	);
	let video = Bytes::from(vec![7_u8; 3000]);
	let payload = RtmpMessage::VideoData { data: video.clone() }
		.into_message_payload(RtmpTimestamp::new(1234), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	// One chunk at the new size; at the default it would be 24.
	assert!(packet.bytes.len() < video.len() + 20);
	input.extend_from_slice(&packet.bytes);

	let results = session.handle_input(&input, Duration::ZERO).unwrap();
	let (_, events) = split_results(&mut deserializer, results);
	assert!(
		matches!(&events[..], [ClientSessionEvent::VideoDataReceived { data, .. }] if *data == video),
		"{events:?}"
	);
}

#[test]
fn active_play_session_raises_events_when_audio_data_received() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_play_request(config, &mut session, &mut serializer, &mut deserializer);

	let audio_data = Bytes::from(vec![1, 2, 3, 4, 5]);
	let message = RtmpMessage::AudioData {
		data: audio_data.clone(),
	};
	let payload = message
		.into_message_payload(RtmpTimestamp::new(1234), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events received");
	match events.remove(0) {
		ClientSessionEvent::AudioDataReceived { data, timestamp } => {
			assert_eq!(timestamp, RtmpTimestamp::new(1234), "Unexpected timestamp");
			assert_eq!(&data[..], &audio_data[..], "Unexpected audio data");
		}

		x => panic!("Expected video data received event, instead received: {:?}", x),
	}
}

#[test]
fn can_receive_audio_data_prior_to_play_request_being_accepted() {
	let app_name = "test".to_string();
	let stream_key = "test-key".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect(app_name.clone(), &mut session, &mut serializer, &mut deserializer);

	let result = session.request_playback(stream_key.clone(), Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	let transaction_id = match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected stream id");
			assert_eq!(command_name, "createStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				0,
				"Uenxpected number of additional arguments"
			);
			transaction_id
		}

		x => panic!("Unexpected response seen: {:?}", x),
	};

	let (created_stream_id, create_stream_response) =
		get_create_stream_success_response(transaction_id, &mut serializer);
	let results = session
		.handle_input(&create_stream_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 2, "Expected one response returned");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
				stream_id,
				buffer_length,
			}),
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(stream_id, created_stream_id, "Unexpected user control stream id");
			assert_eq!(
				buffer_length, config.playback_buffer_length_ms,
				"Unexpected playback buffer length"
			);
		}

		x => panic!("Expected set buffer length message, instead received: {:?}", x),
	}

	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(
				payload.message_stream_id, created_stream_id,
				"Unexpected message stream id"
			);
			assert_eq!(command_name, "play".to_string(), "Unexpected command name");
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				1,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Utf8String(stream_key.clone()),
				"Unexpected stream key"
			);
		}

		x => panic!("Expected play message, instead received: {:?}", x),
	};

	let audio_data = Bytes::from(vec![1, 2, 3, 4, 5]);
	let message = RtmpMessage::AudioData {
		data: audio_data.clone(),
	};
	let payload = message
		.into_message_payload(RtmpTimestamp::new(1234), created_stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events received");
	match events.remove(0) {
		ClientSessionEvent::AudioDataReceived { data, timestamp } => {
			assert_eq!(timestamp, RtmpTimestamp::new(1234), "Unexpected timestamp");
			assert_eq!(&data[..], &audio_data[..], "Unexpected audio data");
		}

		x => panic!("Expected audio data received event, instead received: {:?}", x),
	}
}

#[test]
fn can_receive_video_data_prior_to_play_request_being_accepted() {
	let app_name = "test".to_string();
	let stream_key = "test-key".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect(app_name.clone(), &mut session, &mut serializer, &mut deserializer);

	let result = session.request_playback(stream_key.clone(), Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	let transaction_id = match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected stream id");
			assert_eq!(command_name, "createStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				0,
				"Uenxpected number of additional arguments"
			);
			transaction_id
		}

		x => panic!("Unexpected response seen: {:?}", x),
	};

	let (created_stream_id, create_stream_response) =
		get_create_stream_success_response(transaction_id, &mut serializer);
	let results = session
		.handle_input(&create_stream_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 2, "Expected one response returned");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
				stream_id,
				buffer_length,
			}),
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(stream_id, created_stream_id, "Unexpected user control stream id");
			assert_eq!(
				buffer_length, config.playback_buffer_length_ms,
				"Unexpected playback buffer length"
			);
		}

		x => panic!("Expected set buffer length message, instead received: {:?}", x),
	}

	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(
				payload.message_stream_id, created_stream_id,
				"Unexpected message stream id"
			);
			assert_eq!(command_name, "play".to_string(), "Unexpected command name");
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				1,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Utf8String(stream_key.clone()),
				"Unexpected stream key"
			);
		}

		x => panic!("Expected play message, instead received: {:?}", x),
	};

	let video_data = Bytes::from(vec![1, 2, 3, 4, 5]);
	let message = RtmpMessage::VideoData {
		data: video_data.clone(),
	};
	let payload = message
		.into_message_payload(RtmpTimestamp::new(1234), created_stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events received");
	match events.remove(0) {
		ClientSessionEvent::VideoDataReceived { data, timestamp } => {
			assert_eq!(timestamp, RtmpTimestamp::new(1234), "Unexpected timestamp");
			assert_eq!(&data[..], &video_data[..], "Unexpected video data");
		}

		x => panic!("Expected video data received event, instead received: {:?}", x),
	}
}

#[test]
fn can_stop_playback() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_play_request(config, &mut session, &mut serializer, &mut deserializer);

	let results = session.stop_playback(Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, stream_id, "Unexpected message stream id");
			assert_eq!(command_name, "deleteStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				1,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Number(stream_id as f64),
				"Unexpected argument stream id"
			);
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
		}

		x => panic!("Expected Amf0 command, instead received: {:?}", x),
	}
}

#[test]
fn automatically_responds_to_ping_requests() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::UserControl(UserControlEvent::PingRequest(RtmpTimestamp::new(5230)));

	let payload = message.into_message_payload(RtmpTimestamp::new(6000), 0).unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session
		.handle_input(&packet.bytes[..], Duration::from_millis(25_001))
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 1, "Expected one response for handling ping request");
	match responses.remove(0) {
		(payload, RtmpMessage::UserControl(UserControlEvent::PingResponse(timestamp))) => {
			assert_eq!(payload.timestamp.value, 25_001);
			assert_eq!(timestamp, RtmpTimestamp::new(5230), "Unexpected timestamp");
		}

		x => panic!("Expected PingResponse, found {:?}", x),
	}
}

#[test]
fn event_raised_when_ping_response_received() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::UserControl(UserControlEvent::PingResponse(RtmpTimestamp::new(5230)));

	let payload = message.into_message_payload(RtmpTimestamp::new(6000), 0).unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "One event expected");
	match events.remove(0) {
		ClientSessionEvent::PingResponseReceived { timestamp } => {
			assert_eq!(timestamp, RtmpTimestamp::new(5230), "Unexpected timestamp received");
		}

		x => panic!("Expected PingResponse event, instead received {:?}", x),
	}
}

#[test]
fn can_send_ping_request() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);

	let (packet, sent_timestamp) = session.send_ping_request(Duration::ZERO).unwrap();
	let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();
	let message = payload.decode_for_test().unwrap();

	match message {
		RtmpMessage::UserControl(UserControlEvent::PingRequest(timestamp)) => {
			assert_eq!(timestamp, sent_timestamp, "Unexpected timestamp in outbound message");
		}

		x => panic!("Expected PingRequest being sent, instead found {:?}", x),
	}
}

#[test]
fn sends_ack_after_receiving_window_ack_bytes() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let _ = perform_successful_play_request(config, &mut session, &mut serializer, &mut deserializer);

	let window_ack_message = RtmpMessage::WindowAcknowledgement { size: 100 };
	let window_ack_payload = window_ack_message
		.into_message_payload(RtmpTimestamp::new(0), 0)
		.unwrap();
	let window_ack_packet = serializer.serialize(&window_ack_payload, false, false).unwrap();
	let results = session
		.handle_input(&window_ack_packet.bytes[..], Duration::ZERO)
		.unwrap();
	consume_results(&mut deserializer, results);

	let mut bytes = BytesMut::new();
	bytes.extend_from_slice(&[1; 101]);
	let video_message = RtmpMessage::VideoData { data: bytes.freeze() };
	let video_payload = video_message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	let video_packet = serializer.serialize(&video_payload, false, false).unwrap();
	let results = session.handle_input(&video_packet.bytes[..], Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(_, RtmpMessage::Acknowledgement { sequence_number: _ }) => (), // No good way to predict sequence number
		x => panic!("Expected Acknowledgement, instead received: {:?}", x),
	}

	let mut bytes = BytesMut::new();
	bytes.extend_from_slice(&[1; 1]);
	let video_message = RtmpMessage::VideoData { data: bytes.freeze() };
	let video_payload = video_message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	let video_packet = serializer.serialize(&video_payload, false, false).unwrap();
	let results = session.handle_input(&video_packet.bytes[..], Duration::ZERO).unwrap();
	let (responses, _) = split_results(&mut deserializer, results);
	assert_eq!(responses.len(), 0, "Expected no responses");

	let mut bytes = BytesMut::new();
	bytes.extend_from_slice(&[1; 100]);
	let video_message = RtmpMessage::VideoData { data: bytes.freeze() };
	let video_payload = video_message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	let video_packet = serializer.serialize(&video_payload, false, false).unwrap();
	let results = session.handle_input(&video_packet.bytes[..], Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);
	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(_, RtmpMessage::Acknowledgement { sequence_number: _ }) => (), // No good way to predict sequence number
		x => panic!("Expected Acknowledgement, instead received: {:?}", x),
	}
}

#[test]
fn event_raised_when_server_sends_an_acknowledgement() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::Acknowledgement { sequence_number: 1234 };
	let payload = message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let results = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events");
	match events.remove(0) {
		ClientSessionEvent::AcknowledgementReceived { bytes_received } => {
			assert_eq!(bytes_received, 1234, "Incorrect number of bytes received in event");
		}

		x => panic!("Expected acknowledgement received event, instead got: {:?}", x),
	}
}

#[test]
fn successful_publish_request_workflow() {
	let stream_key = "test-key".to_string();
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);

	let result = session
		.request_publishing(stream_key.clone(), PublishMode::Live, Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	let transaction_id = match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected stream id");
			assert_eq!(command_name, "createStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				0,
				"Uenxpected number of additional arguments"
			);
			transaction_id
		}

		x => panic!("Unexpected response seen: {:?}", x),
	};

	let (created_stream_id, create_stream_response) =
		get_create_stream_success_response(transaction_id, &mut serializer);
	let results = session
		.handle_input(&create_stream_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(
			_,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(command_name, "publish".to_string(), "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
			assert_eq!(
				additional_arguments.len(),
				2,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Utf8String(stream_key.clone()),
				"Unexpected stream key"
			);
			assert_eq!(
				additional_arguments[1],
				Amf0Value::Utf8String("live".to_string()),
				"Unexpected publish type"
			);
			transaction_id
		}

		x => panic!("Expected amf0 command, received: {:?}", x),
	};

	let publish_response = get_publish_success_response(&mut serializer, created_stream_id);
	let results = session
		.handle_input(&publish_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (_, mut events) = split_results(&mut deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events");
	match events.remove(0) {
		ClientSessionEvent::PublishRequestAccepted => (),
		x => panic!("Expected publish request accepted event, instead received: {:?}", x),
	}
}

#[test]
fn publisher_can_send_metadata() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_publish_request(&mut session, &mut serializer, &mut deserializer);

	let mut metadata = StreamMetadata::new();
	metadata.video_width = Some(100);
	metadata.video_height = Some(101);
	metadata.video_codec_id = Some(10);
	metadata.video_frame_rate = Some(102.0);
	metadata.video_bitrate_kbps = Some(103);
	metadata.audio_codec_id = Some(7);
	metadata.audio_bitrate_kbps = Some(104);
	metadata.audio_sample_rate = Some(105);
	metadata.audio_channels = Some(106);
	metadata.audio_is_stereo = Some(true);
	metadata.encoder = Some("encoder".to_string());

	let result = session.publish_metadata(&metadata, Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(payload, RtmpMessage::Amf0Data { mut values }) => {
			assert_eq!(payload.message_stream_id, stream_id, "Unexpected stream id");
			assert_eq!(values.len(), 3, "Unexpected number of arguments");

			match values.remove(0) {
				Amf0Value::Utf8String(string) => {
					assert_eq!(string, "@setDataFrame".to_string(), "Unexpected first parameter")
				}
				x => panic!("Expected Amf0 string, instead got {:?}", x),
			}

			match values.remove(0) {
				Amf0Value::Utf8String(string) => {
					assert_eq!(string, "onMetaData".to_string(), "Unexpected second parameter")
				}
				x => panic!("Expected Amf0 string, instead got {:?}", x),
			}

			match values.remove(0) {
				Amf0Value::Object(properties) => {
					assert_eq!(
						properties.get("width"),
						Some(&Amf0Value::Number(100.0)),
						"Unexpected video width"
					);
					assert_eq!(
						properties.get("height"),
						Some(&Amf0Value::Number(101.0)),
						"Unexpected video height"
					);
					assert_eq!(
						properties.get("videocodecid"),
						Some(&Amf0Value::Number(10.0)),
						"Unexpected video codec"
					);
					assert_eq!(
						properties.get("framerate"),
						Some(&Amf0Value::Number(102.0)),
						"Unexpected framerate"
					);
					assert_eq!(
						properties.get("videodatarate"),
						Some(&Amf0Value::Number(103.0)),
						"Unexpected video bitrate"
					);
					assert_eq!(
						properties.get("audiocodecid"),
						Some(&Amf0Value::Number(7.0)),
						"Unexpected audio codec"
					);
					assert_eq!(
						properties.get("audiodatarate"),
						Some(&Amf0Value::Number(104.0)),
						"Unexpected audio bitrate"
					);
					assert_eq!(
						properties.get("audiosamplerate"),
						Some(&Amf0Value::Number(105.0)),
						"Unexpected audio sample rate"
					);
					assert_eq!(
						properties.get("audiochannels"),
						Some(&Amf0Value::Number(106.0)),
						"Unexpected audio channels"
					);
					assert_eq!(
						properties.get("stereo"),
						Some(&Amf0Value::Boolean(true)),
						"Unexpected stereo value"
					);
					assert_eq!(
						properties.get("encoder"),
						Some(&Amf0Value::Utf8String("encoder".to_string())),
						"Unexpected encoder value"
					);
				}

				x => panic!("Expected Amf0 object, instead got {:?}", x),
			}
		}

		x => panic!("Expected amf0 data, instead received {:?}", x),
	}
}

#[test]
fn publisher_can_send_video_data() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_publish_request(&mut session, &mut serializer, &mut deserializer);

	let data = Bytes::from(vec![1, 2, 3, 4, 5]);
	let result = session
		.publish_video_data(data.clone(), RtmpTimestamp::new(1234), false)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(payload, RtmpMessage::VideoData { data: message_data }) => {
			assert_eq!(
				payload.timestamp,
				RtmpTimestamp::new(1234),
				"Unexpected message time stamp"
			);
			assert_eq!(payload.message_stream_id, stream_id, "Unexpected message stream id");
			assert_eq!(&message_data[..], &data[..], "Unexpected video data")
		}

		x => panic!("Expected video data, instead got {:?}", x),
	}
}

/// A remote repeating its Publish.Start leaves the publish running.
#[test]
fn a_repeated_publish_start_is_ignored() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_publish_request(&mut session, &mut serializer, &mut deserializer);

	let repeat = get_publish_success_response(&mut serializer, stream_id);
	let results = session.handle_input(&repeat.bytes[..], Duration::ZERO).unwrap();
	assert!(results.is_empty(), "{results:?}");
	session
		.publish_video_data(Bytes::from_static(&[1]), RtmpTimestamp::new(0), false)
		.unwrap();
}

#[test]
fn publisher_can_send_audio_data() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_publish_request(&mut session, &mut serializer, &mut deserializer);

	let data = Bytes::from(vec![1, 2, 3, 4, 5]);
	let result = session
		.publish_audio_data(data.clone(), RtmpTimestamp::new(1234), false)
		.unwrap();
	let (mut responses, _) = split_results(&mut deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(payload, RtmpMessage::AudioData { data: message_data }) => {
			assert_eq!(payload.message_stream_id, stream_id, "Unexpected message stream id");
			assert_eq!(
				payload.timestamp,
				RtmpTimestamp::new(1234),
				"Unexpected message time stamp"
			);
			assert_eq!(&message_data[..], &data[..], "Unexpected audio data")
		}

		x => panic!("Expected audio data, instead got {:?}", x),
	}
}

#[test]
fn can_stop_publishing() {
	let config = ClientSessionConfig::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());

	perform_successful_connect("test".to_string(), &mut session, &mut serializer, &mut deserializer);
	let stream_id = perform_successful_publish_request(&mut session, &mut serializer, &mut deserializer);

	let results = session.stop_publishing(Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(&mut deserializer, results);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, stream_id, "Unexpected message stream id");
			assert_eq!(command_name, "deleteStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				1,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Number(stream_id as f64),
				"Unexpected argument stream id"
			);
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
		}

		x => panic!("Expected Amf0 command, instead received: {:?}", x),
	}
}

fn split_results(
	deserializer: &mut ChunkDeserializer,
	mut results: Vec<ClientSessionResult>,
) -> (Vec<(MessagePayload, RtmpMessage)>, Vec<ClientSessionEvent>) {
	let mut responses = Vec::new();
	let mut events = Vec::new();

	for result in results.drain(..) {
		match result {
			ClientSessionResult::OutboundResponse(packet) => {
				let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();
				let message = payload.decode_for_test().unwrap();
				if let RtmpMessage::SetChunkSize { size } = message {
					deserializer.set_max_chunk_size(size as usize).unwrap()
				}

				println!("response received: {:?}", message);
				responses.push((payload, message));
			}

			ClientSessionResult::RaisedEvent(event) => {
				println!("event received: {:?}", event);
				events.push(event);
			}

			ClientSessionResult::UnhandleableMessageReceived(payload) => {
				println!("unhandleable message: {:?}", payload);
			}
		}
	}

	(responses, events)
}

fn consume_results(deserializer: &mut ChunkDeserializer, results: Vec<ClientSessionResult>) {
	// Needed to keep the deserializer up to date
	split_results(deserializer, results);
}

fn get_connect_success_response(serializer: &mut ChunkSerializer) -> Packet {
	let mut command_properties = HashMap::new();
	command_properties.insert("fmsVer".to_string(), Amf0Value::Utf8String("fms".to_string()));
	command_properties.insert("capabilities".to_string(), Amf0Value::Number(31.0));

	let mut additional_properties = HashMap::new();
	additional_properties.insert("level".to_string(), Amf0Value::Utf8String("status".to_string()));
	additional_properties.insert(
		"code".to_string(),
		Amf0Value::Utf8String("NetConnection.Connect.Success".to_string()),
	);
	additional_properties.insert("description".to_string(), Amf0Value::Utf8String("hi".to_string()));
	additional_properties.insert("objectEncoding".to_string(), Amf0Value::Number(0.0));

	let message = RtmpMessage::Amf0Command {
		command_name: "_result".to_string(),
		transaction_id: 1.0,
		command_object: Amf0Value::Object(command_properties),
		additional_arguments: vec![Amf0Value::Object(additional_properties)],
	};

	let payload = message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	serializer.serialize(&payload, false, false).unwrap()
}

fn get_connect_error_response(serializer: &mut ChunkSerializer) -> Packet {
	let mut command_properties = HashMap::new();
	command_properties.insert("fmsVer".to_string(), Amf0Value::Utf8String("fms".to_string()));
	command_properties.insert("capabilities".to_string(), Amf0Value::Number(31.0));

	let mut additional_properties = HashMap::new();
	additional_properties.insert("level".to_string(), Amf0Value::Utf8String("error".to_string()));
	additional_properties.insert(
		"code".to_string(),
		Amf0Value::Utf8String("NetConnection.Connect.Failed".to_string()),
	);
	additional_properties.insert("description".to_string(), Amf0Value::Utf8String("hi".to_string()));
	additional_properties.insert("objectEncoding".to_string(), Amf0Value::Number(0.0));

	let message = RtmpMessage::Amf0Command {
		command_name: "_error".to_string(),
		transaction_id: 1.0,
		command_object: Amf0Value::Object(command_properties),
		additional_arguments: vec![Amf0Value::Object(additional_properties)],
	};

	let payload = message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	serializer.serialize(&payload, false, false).unwrap()
}

fn get_create_stream_success_response(transaction_id: f64, serializer: &mut ChunkSerializer) -> (u32, Packet) {
	let stream_id = rand::random::<u32>();
	let message = RtmpMessage::Amf0Command {
		command_name: "_result".to_string(),
		command_object: Amf0Value::Null,
		additional_arguments: vec![Amf0Value::Number(stream_id as f64)],
		transaction_id,
	};

	let payload = message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	(stream_id, packet)
}

fn get_play_success_response(serializer: &mut ChunkSerializer, stream_id: u32) -> Packet {
	let mut additional_properties = HashMap::new();
	additional_properties.insert("level".to_string(), Amf0Value::Utf8String("status".to_string()));
	additional_properties.insert(
		"code".to_string(),
		Amf0Value::Utf8String("NetStream.Play.Start".to_string()),
	);
	additional_properties.insert("description".to_string(), Amf0Value::Utf8String("hi".to_string()));

	let message = RtmpMessage::Amf0Command {
		command_name: "onStatus".to_string(),
		transaction_id: 0.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![Amf0Value::Object(additional_properties)],
	};

	let payload = message.into_message_payload(RtmpTimestamp::new(0), stream_id).unwrap();
	serializer.serialize(&payload, false, false).unwrap()
}

fn get_publish_success_response(serializer: &mut ChunkSerializer, stream_id: u32) -> Packet {
	let mut additional_properties = HashMap::new();
	additional_properties.insert("level".to_string(), Amf0Value::Utf8String("status".to_string()));
	additional_properties.insert(
		"code".to_string(),
		Amf0Value::Utf8String("NetStream.Publish.Start".to_string()),
	);
	additional_properties.insert("description".to_string(), Amf0Value::Utf8String("hi".to_string()));

	let message = RtmpMessage::Amf0Command {
		command_name: "onStatus".to_string(),
		transaction_id: 0.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![Amf0Value::Object(additional_properties)],
	};

	let payload = message.into_message_payload(RtmpTimestamp::new(0), stream_id).unwrap();
	serializer.serialize(&payload, false, false).unwrap()
}

fn perform_successful_connect(
	app_name: String,
	session: &mut ClientSession,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) {
	let results = session.request_connection(app_name, Duration::ZERO).unwrap();
	consume_results(deserializer, vec![results]);

	let response = get_connect_success_response(serializer);
	let results = session.handle_input(&response.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(deserializer, results);

	assert_eq!(events.len(), 1, "Expected one event returned");
	match events.remove(0) {
		ClientSessionEvent::ConnectionRequestAccepted { .. } => (),
		x => panic!("Expected connection accepted event, instead received: {:?}", x),
	}
}

fn perform_successful_play_request(
	config: ClientSessionConfig,
	session: &mut ClientSession,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> u32 {
	let stream_key = "abcd".to_string();
	let result = session.request_playback(stream_key.clone(), Duration::ZERO).unwrap();
	let (mut responses, _) = split_results(deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	let transaction_id = match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected stream id");
			assert_eq!(command_name, "createStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				0,
				"Uenxpected number of additional arguments"
			);
			transaction_id
		}

		x => panic!("Unexpected response seen: {:?}", x),
	};

	let (created_stream_id, create_stream_response) = get_create_stream_success_response(transaction_id, serializer);
	let results = session
		.handle_input(&create_stream_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(deserializer, results);

	assert_eq!(responses.len(), 2, "Expected one response returned");
	match responses.remove(0) {
		(
			payload,
			RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
				stream_id,
				buffer_length,
			}),
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected message stream id");
			assert_eq!(stream_id, created_stream_id, "Unexpected user control stream id");
			assert_eq!(
				buffer_length, config.playback_buffer_length_ms,
				"Unexpected playback buffer length"
			);
		}

		x => panic!("Expected set buffer length message, instead received: {:?}", x),
	}

	match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(
				payload.message_stream_id, created_stream_id,
				"Unexpected message stream id"
			);
			assert_eq!(command_name, "play".to_string(), "Unexpected command name");
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				1,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Utf8String(stream_key.clone()),
				"Unexpected stream key"
			);
		}

		x => panic!("Expected play message, instead received: {:?}", x),
	};

	let play_response = get_play_success_response(serializer, created_stream_id);
	let results = session.handle_input(&play_response.bytes[..], Duration::ZERO).unwrap();
	let (_, mut events) = split_results(deserializer, results);

	assert_eq!(events.len(), 1, "Expected one event returned");
	match events.remove(0) {
		ClientSessionEvent::PlaybackRequestAccepted => (),
		x => panic!("Expected playback accepted event, instead received: {:?}", x),
	}

	created_stream_id
}

fn perform_successful_publish_request(
	session: &mut ClientSession,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> u32 {
	let stream_key = "abcd".to_string();
	let result = session
		.request_publishing(stream_key.clone(), PublishMode::Live, Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(deserializer, vec![result]);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	let transaction_id = match responses.remove(0) {
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(payload.message_stream_id, 0, "Unexpected stream id");
			assert_eq!(command_name, "createStream", "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(
				additional_arguments.len(),
				0,
				"Uenxpected number of additional arguments"
			);
			transaction_id
		}

		x => panic!("Unexpected response seen: {:?}", x),
	};

	let (created_stream_id, create_stream_response) = get_create_stream_success_response(transaction_id, serializer);
	let results = session
		.handle_input(&create_stream_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (mut responses, _) = split_results(deserializer, results);

	assert_eq!(responses.len(), 1, "Unexpected number of responses");
	match responses.remove(0) {
		(
			_,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				additional_arguments,
			},
		) => {
			assert_eq!(command_name, "publish".to_string(), "Unexpected command name");
			assert_eq!(command_object, Amf0Value::Null, "Unexpected command object");
			assert_eq!(transaction_id, 0.0, "Unexpected transaction id");
			assert_eq!(
				additional_arguments.len(),
				2,
				"Unexpected number of additional arguments"
			);
			assert_eq!(
				additional_arguments[0],
				Amf0Value::Utf8String(stream_key.clone()),
				"Unexpected stream key"
			);
			assert_eq!(
				additional_arguments[1],
				Amf0Value::Utf8String("live".to_string()),
				"Unexpected publish type"
			);
			transaction_id
		}

		x => panic!("Expected amf0 command, received: {:?}", x),
	};

	let publish_response = get_publish_success_response(serializer, created_stream_id);
	let results = session
		.handle_input(&publish_response.bytes[..], Duration::ZERO)
		.unwrap();
	let (_, mut events) = split_results(deserializer, results);

	assert_eq!(events.len(), 1, "Unexpected number of events");
	match events.remove(0) {
		ClientSessionEvent::PublishRequestAccepted => (),
		x => panic!("Expected publish request accepted event, instead received: {:?}", x),
	}

	created_stream_id
}
