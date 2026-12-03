mod active_stream;
mod config;
mod errors;
mod events;
mod outstanding_requests;
mod publish_mode;
mod result;
mod session_state;

#[cfg(test)]
mod tests;

use self::active_stream::{ActiveStream, StreamState};
use self::outstanding_requests::OutstandingRequest;
use self::session_state::SessionState;
use super::connection::{Connection, Session};
use crate::amf0::{Amf0Value, Value, Values};
#[cfg(any(test, feature = "fuzz"))]
use crate::chunk_io::ChunkDeserializer;
#[cfg(test)]
use crate::chunk_io::ChunkSerializer;
use crate::chunk_io::Packet;
use crate::messages::{Amf0Message, MessagePayload};
use crate::messages::{PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::sessions::capabilities::{
	FOURCC_CAN_DECODE, merge_fourcc_support, parse_caps_ex, parse_fourcc_info_map, parse_fourcc_list,
};
use crate::sessions::{CodecError, StreamMetadata};
use crate::time::RtmpTimestamp;
use bytes::Bytes;
use std::collections::HashMap;
use std::time::Duration;

pub use self::config::ServerSessionConfig;
pub use self::errors::ServerSessionError;
pub use self::events::{PlayStartValue, ServerSessionEvent};
pub use self::publish_mode::PublishMode;
pub use self::result::ServerSessionResult;

/// A session that represents the server side of a single RTMP connection.
///
/// The `ServerSession` encapsulates the process of parsing RTMP chunks coming in from a client
/// into RTMP messages and performs common server side workflows to handle those messages.  It can
/// either provide pre-serialized messages to be sent back to the client or events that
/// parent applications can perform custom logic against (like verifying if a connection request
/// should be accepted or not).
///
/// The `ServerSession` does not care how RTMP chunks (encoded as bytes) come in or get sent out,
/// but leaves that up to the application utilizing the `ServerSession`.
///
/// Due to the header compression properties of the RTMP chunking protocol it is required that
/// all bytes **after** the handshake has been completed are passed into the `ServerSession`, that
/// all responses returned by the `ServerSession` are sent to the client **in order**, and that
/// no additional bytes are sent to the client.  Any violation of these rules have a high
/// high probability of causing RTMP chunk parsing errors by the peer or by the `ServerSession`
/// instance itself.
pub struct ServerSession {
	connection: Connection,
	request: Option<OutstandingRequest>,
	current_state: SessionState,
	fms_version: String,
	object_encoding: f64,
	active_stream: Option<ActiveStream>,
	connect_response_properties: HashMap<String, Amf0Value>,
}

impl Session for ServerSession {
	type Error = ServerSessionError;
	type Result = ServerSessionResult;
	fn outbound(packet: Packet) -> Self::Result {
		ServerSessionResult::OutboundResponse(packet)
	}
	fn handle_message(
		&mut self,
		payload: MessagePayload,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<Self::Result>, Self::Error> {
		if let Some(amf0) = payload.amf0().map_err(CodecError::from)? {
			return Ok(match amf0 {
				Amf0Message::Command {
					name,
					transaction_id,
					object,
					arguments,
				} => self.handle_amf0_command(
					payload.message_stream_id,
					name,
					transaction_id,
					object,
					arguments,
					outbound_timestamp,
				)?,
				Amf0Message::Data(_) => self.handle_amf0_data(&payload),
			});
		}
		let message = payload.to_rtmp_message().map_err(CodecError::from)?;

		Ok(match message {
			RtmpMessage::Abort { stream_id } => {
				self.connection.deserializer.abort(stream_id);
				Vec::new()
			}

			RtmpMessage::Acknowledgement { sequence_number } => {
				vec![ServerSessionResult::RaisedEvent(
					ServerSessionEvent::AcknowledgementReceived {
						bytes_received: sequence_number,
					},
				)]
			}

			RtmpMessage::AudioData { data } => self.media_event(payload.message_stream_id, |app_name, stream_key| {
				ServerSessionEvent::AudioDataReceived {
					app_name,
					stream_key,
					data,
					timestamp: payload.timestamp,
				}
			}),

			RtmpMessage::SetChunkSize { size } => {
				self.connection
					.deserializer
					.set_max_chunk_size(size as usize)
					.map_err(CodecError::from)?;
				Vec::new()
			}

			RtmpMessage::SetPeerBandwidth { .. } => Vec::new(),

			RtmpMessage::UserControl(event) => self.handle_user_control(event, outbound_timestamp)?,

			RtmpMessage::VideoData { data } => self.media_event(payload.message_stream_id, |app_name, stream_key| {
				ServerSessionEvent::VideoDataReceived {
					app_name,
					stream_key,
					data,
					timestamp: payload.timestamp,
				}
			}),

			RtmpMessage::WindowAcknowledgement { size } => {
				self.connection.peer_window_ack_size = Some(size);
				Vec::new()
			}

			_ => vec![ServerSessionResult::UnhandleableMessageReceived(payload)],
		})
	}

	fn connection(&mut self) -> &mut Connection {
		&mut self.connection
	}
}

impl ServerSession {
	/// Creates a new server session.
	///
	/// Returns the initial outbound RTMP messages with timestamp zero.
	pub fn new(config: ServerSessionConfig) -> Result<(ServerSession, Vec<ServerSessionResult>), ServerSessionError> {
		let mut session = ServerSession {
			connection: Connection::default(),
			request: None,
			current_state: SessionState::Started,
			fms_version: config.fms_version,
			object_encoding: 0.0,
			active_stream: None,
			connect_response_properties: HashMap::new(),
		};

		let mut results = Vec::with_capacity(4);
		let timestamp = RtmpTimestamp::new(0);

		let chunk_size_packet = session
			.connection
			.serializer
			.set_max_chunk_size(config.chunk_size, timestamp)
			.map_err(CodecError::from)?;
		results.push(ServerSessionResult::OutboundResponse(chunk_size_packet));

		let window_ack_message = RtmpMessage::WindowAcknowledgement {
			size: config.window_ack_size,
		};
		let window_ack_packet = session.send(window_ack_message, timestamp, 0, true, false)?;
		results.push(ServerSessionResult::OutboundResponse(window_ack_packet));

		let begin_message = RtmpMessage::UserControl(UserControlEvent::StreamBegin(0));

		let begin_packet = session.send(begin_message, timestamp, 0, true, false)?;
		results.push(ServerSessionResult::OutboundResponse(begin_packet));

		let peer_message = RtmpMessage::SetPeerBandwidth {
			size: config.peer_bandwidth,
			limit_type: PeerBandwidthLimitType::Dynamic,
		};
		let peer_packet = session.send(peer_message, timestamp, 0, true, false)?;
		results.push(ServerSessionResult::OutboundResponse(peer_packet));

		if config.send_on_bw_done_message_on_start {
			let bw_done_message = RtmpMessage::Amf0Command {
				command_name: "onBWDone".to_string(),
				transaction_id: 0.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![Amf0Value::Number(8192_f64)],
			};

			let bw_done_packet = session.send(bw_done_message, timestamp, 0, true, false)?;
			results.push(ServerSessionResult::OutboundResponse(bw_done_packet));
		}

		Ok((session, results))
	}

	/// Sets extra name-value pairs to include in the command (properties) object of the
	/// `_result` sent when a connection request is accepted, alongside `fmsVer` and
	/// `capabilities`. This lets a server advertise enhanced-RTMP capabilities (e.g.
	/// `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`) in its connect response.
	///
	/// Must be called before `accept_request` for the connection request. When empty
	/// (the default) the `_result` is unchanged. Keys here override the built-in
	/// `fmsVer`/`capabilities` if they collide.
	pub fn set_connect_response_properties(&mut self, properties: HashMap<String, Amf0Value>) {
		self.connect_response_properties = properties;
	}

	/// The chunk decoder fed by `handle_input`, for the fuzz target's bounds check.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn deserializer(&self) -> &ChunkDeserializer {
		&self.connection.deserializer
	}

	/// Takes in bytes that are encoding RTMP chunks and returns any responses or events that can
	/// be reacted to.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn handle_input(
		&mut self,
		bytes: &[u8],
		elapsed: Duration,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		self.receive(bytes, elapsed)
	}

	/// Tells the server session that it should accept an outstanding request
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn accept_request(
		&mut self,
		request_id: u32,
		elapsed: Duration,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		if self.request.as_ref().map(OutstandingRequest::id) != Some(request_id) {
			return Err(ServerSessionError::InvalidRequestId);
		}
		let request = match self.request.take() {
			Some(x) => x,
			None => return Err(ServerSessionError::InvalidRequestId),
		};

		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		match request {
			OutstandingRequest::ConnectionRequest {
				app_name,
				transaction_id,
			} => self.accept_connection_request(app_name, transaction_id, outbound_timestamp),

			OutstandingRequest::PublishRequested { stream_key, stream_id } => {
				self.accept_publish_request(stream_id, stream_key, outbound_timestamp)
			}

			OutstandingRequest::PlayRequested { stream_key, stream_id } => {
				self.accept_play_request(stream_id, stream_key, outbound_timestamp)
			}
		}
	}

	/// Tells the server session that it should reject an outstanding request
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn reject_request(
		&mut self,
		request_id: u32,
		code: &str,
		description: &str,
		elapsed: Duration,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		if self.request.as_ref().map(OutstandingRequest::id) != Some(request_id) {
			return Err(ServerSessionError::InvalidRequestId);
		}
		let request = match self.request.take() {
			Some(x) => x,
			None => return Err(ServerSessionError::InvalidRequestId),
		};

		self.current_state = SessionState::Completed;
		self.active_stream = None;

		let (transaction_id, stream_id) = match request {
			OutstandingRequest::ConnectionRequest { transaction_id, .. } => (transaction_id, 0),
			OutstandingRequest::PublishRequested { stream_id, .. } => (0.0, stream_id),
			OutstandingRequest::PlayRequested { stream_id, .. } => (0.0, stream_id),
		};

		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let packet = self.create_error_packet(code, description, transaction_id, stream_id, outbound_timestamp)?;

		Ok(vec![ServerSessionResult::OutboundResponse(packet)])
	}

	/// Prepares metadata information to be sent to the client
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn send_metadata(
		&mut self,
		stream_id: u32,
		metadata: &StreamMetadata,
		elapsed: Duration,
	) -> Result<Packet, ServerSessionError> {
		let message = RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("onMetaData".to_string()),
				Amf0Value::Object(metadata.to_properties()),
			],
		};

		self.send(message, RtmpTimestamp::from_elapsed(elapsed), stream_id, false, false)
	}

	/// Prepare video data to be sent to the client
	pub fn send_video_data(
		&mut self,
		stream_id: u32,
		data: Bytes,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<Packet, ServerSessionError> {
		let message = RtmpMessage::VideoData { data };
		self.send(message, timestamp, stream_id, false, can_be_dropped)
	}

	/// Prepare audio data to be sent to the client
	pub fn send_audio_data(
		&mut self,
		stream_id: u32,
		data: Bytes,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<Packet, ServerSessionError> {
		let message = RtmpMessage::AudioData { data };
		self.send(message, timestamp, stream_id, false, can_be_dropped)
	}

	/// Sends a ping request to the client
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn send_ping_request(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), ServerSessionError> {
		self.ping(elapsed)
	}

	/// Changes stream to Completed, and sends out an
	/// `onStatus(code: NetStream.Play.Complete)`
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn finish_playing(&mut self, stream_id: u32, elapsed: Duration) -> Result<Packet, ServerSessionError> {
		let stream_key = match self.active_stream.as_mut().filter(|_| stream_id == 1) {
			Some(ActiveStream { current_state: state }) => {
				let k = match state {
					StreamState::Playing { stream_key: k } => k.clone(),
					_ => {
						return Err(ServerSessionError::ActionAttemptedOnInactiveStream {
							action: "complete".to_string(),
							stream_id,
						});
					}
				};
				*state = StreamState::Completed;
				k
			}
			_ => {
				return Err(ServerSessionError::ActionAttemptedOnInactiveStream {
					action: "complete".to_string(),
					stream_id,
				});
			}
		};

		let description = format!("Stream playback is completed for {}", stream_key);
		let status_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(create_status_object(
				"status",
				"NetStream.Play.Complete",
				description.as_ref(),
			))],
		};

		self.send(
			status_message,
			RtmpTimestamp::from_elapsed(elapsed),
			stream_id,
			false,
			false,
		)
	}

	fn handle_amf0_command(
		&mut self,
		stream_id: u32,
		name: &str,
		transaction_id: f64,
		command_object: Value<'_>,
		additional_args: Values<'_>,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		let results = match name {
			"connect" => self.handle_command_connect(transaction_id, command_object)?,
			"closeStream" | "deleteStream" => self.handle_command_close_stream(additional_args, outbound_timestamp)?,
			"createStream" => self.handle_command_create_stream(transaction_id, outbound_timestamp)?,
			"play" | "publish" => {
				self.handle_stream_request(name, stream_id, transaction_id, additional_args, outbound_timestamp)?
			}

			_ => vec![ServerSessionResult::RaisedEvent(
				ServerSessionEvent::UnhandleableAmf0Command {
					command_name: name.to_owned(),
					transaction_id,
				},
			)],
		};

		Ok(results)
	}

	fn handle_command_connect(
		&mut self,
		transaction_id: f64,
		command_object: Value<'_>,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		if !matches!(self.current_state, SessionState::Started) || self.request.is_some() {
			return Err(ServerSessionError::RepeatedConnect);
		}

		let properties = match command_object {
			Value::Object(properties) => properties,
			_ => return Err(ServerSessionError::NoAppNameForConnectionRequest),
		};

		let app_name = match properties.get("app") {
			Some(Value::Utf8String(app)) => app.to_string(),
			_ => return Err(ServerSessionError::NoAppNameForConnectionRequest),
		};

		// The URL the client dialed, which is the only place plaintext RTMP carries
		// the hostname; an embedder that routes by it reads it off the request.
		let tc_url = match properties.get("tcUrl") {
			Some(Value::Utf8String(url)) if !url.is_empty() => Some(url.to_owned()),
			_ => None,
		};

		self.object_encoding = match properties.get("objectEncoding") {
			Some(Value::Number(number)) => number,
			_ => 0.0,
		};

		let caps_ex = parse_caps_ex(properties);
		let combined_fourccs = properties.get("fourCcList").map(parse_fourcc_list).unwrap_or_default();
		let mut video_fourccs = combined_fourccs.clone();
		let mut audio_fourccs = combined_fourccs;
		if let Some(value) = properties.get("videoFourCcInfoMap") {
			merge_fourcc_support(&mut video_fourccs, parse_fourcc_info_map(value, FOURCC_CAN_DECODE));
		}
		if let Some(value) = properties.get("audioFourCcInfoMap") {
			merge_fourcc_support(&mut audio_fourccs, parse_fourcc_info_map(value, FOURCC_CAN_DECODE));
		}

		let request = OutstandingRequest::ConnectionRequest {
			app_name: app_name.clone(),
			transaction_id,
		};

		let request_number = request.id();
		self.request = Some(request);

		let event = ServerSessionEvent::ConnectionRequested {
			app_name,
			request_id: request_number,
			tc_url,
			caps_ex,
			video_fourccs,
			audio_fourccs,
		};

		Ok(vec![ServerSessionResult::RaisedEvent(event)])
	}

	fn handle_command_close_stream(
		&mut self,
		mut arguments: Values<'_>,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		let Some(app_name) = self.app_name() else {
			return Ok(Vec::new());
		};

		// First argument should be the stream id to close
		if arguments.is_empty() {
			return Ok(Vec::new());
		}

		let stream_id = match arguments.next().unwrap() {
			Value::Number(x) => x as u32,
			_ => return Ok(Vec::new()),
		};

		let stream = match self.active_stream.as_mut().filter(|_| stream_id == 1) {
			Some(x) => x,
			None => return Ok(Vec::new()),
		};

		if !matches!(
			stream.current_state,
			StreamState::Publishing { .. } | StreamState::Playing { .. }
		) {
			let packet = self.create_error_packet(
				"NetStream.Call.Failed",
				"stream has not started",
				0.0,
				stream_id,
				outbound_timestamp,
			)?;
			return Ok(vec![ServerSessionResult::OutboundResponse(packet)]);
		}

		// Before we change the stream state we need to grab the info from it for any
		// events that need to be raised
		let results = match stream.current_state {
			StreamState::Publishing { ref stream_key } => {
				let event = ServerSessionEvent::PublishStreamFinished {
					app_name,
					stream_key: stream_key.clone(),
				};

				vec![ServerSessionResult::RaisedEvent(event)]
			}

			StreamState::Playing { ref stream_key } => {
				let event = ServerSessionEvent::PlayStreamFinished {
					app_name,
					stream_key: stream_key.clone(),
				};

				vec![ServerSessionResult::RaisedEvent(event)]
			}

			_ => Vec::new(),
		};

		// A connection carries one publisher identity or one playback, never a replacement.
		stream.current_state = StreamState::Completed;
		self.current_state = SessionState::Completed;
		self.request = None;

		Ok(results)
	}

	fn handle_command_create_stream(
		&mut self,
		transaction_id: f64,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		if self.app_name().is_none() || self.active_stream.is_some() {
			let packet = self.create_error_packet(
				"NetConnection.Call.Failed",
				"one stream is allowed after connect",
				transaction_id,
				0,
				outbound_timestamp,
			)?;
			return Ok(vec![ServerSessionResult::OutboundResponse(packet)]);
		}
		let new_stream_id = 1;

		let new_stream = ActiveStream {
			current_state: StreamState::Created,
		};

		self.active_stream = Some(new_stream);

		let packet = self.create_success_response(
			transaction_id,
			Amf0Value::Null,
			vec![Amf0Value::Number(new_stream_id as f64)],
			0,
			outbound_timestamp,
		)?; // Stream create result must always be on stream 0 for flash clients

		Ok(vec![ServerSessionResult::OutboundResponse(packet)])
	}

	fn handle_stream_request(
		&mut self,
		name: &str,
		stream_id: u32,
		transaction_id: f64,
		mut arguments: Values<'_>,
		timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		let publish = name == "publish";
		let invalid_args = if publish {
			("NetStream.Publish.BadName", "Invalid publish arguments")
		} else {
			("NetStream.Play.Failed", "Invalid play arguments")
		};
		let error = |session: &mut Self, (code, description)| {
			let packet = session.create_error_packet(code, description, transaction_id, stream_id, timestamp)?;
			Ok(vec![ServerSessionResult::OutboundResponse(packet)])
		};
		let Some(Value::Utf8String(stream_key)) = arguments.next() else {
			return error(self, invalid_args);
		};
		let Some(app_name) = self.app_name() else {
			return error(
				self,
				if publish {
					("NetStream.Publish.Failed", "Can't publish before connecting")
				} else {
					("NetStream.Play.Failed", "Can't play before connecting")
				},
			);
		};
		let Some(stream) = self
			.active_stream
			.as_mut()
			.filter(|s| stream_id == 1 && matches!(s.current_state, StreamState::Created))
		else {
			return error(
				self,
				(
					if publish {
						"NetStream.Publish.Failed"
					} else {
						"NetStream.Play.Failed"
					},
					"create one stream before requesting publish or play",
				),
			);
		};
		let (request, event) = if publish {
			let Some(Value::Utf8String(raw_mode)) = arguments.next() else {
				return error(self, ("NetStream.Publish.Failed", "Invalid publish arguments"));
			};
			let mode = if raw_mode.eq_ignore_ascii_case("live") {
				PublishMode::Live
			} else if raw_mode.eq_ignore_ascii_case("record") {
				PublishMode::Record
			} else if raw_mode.eq_ignore_ascii_case("append") {
				PublishMode::Append
			} else {
				let properties =
					create_status_object("error", "NetStream.Publish.Failed", "Invalid publish mode given");
				let packet = self.create_error_response(
					transaction_id,
					Amf0Value::Null,
					vec![Amf0Value::Object(properties)],
					stream_id,
					timestamp,
				)?;
				return Ok(vec![ServerSessionResult::OutboundResponse(packet)]);
			};
			let request = OutstandingRequest::PublishRequested {
				stream_key: stream_key.to_owned(),
				stream_id,
			};
			let event = ServerSessionEvent::PublishStreamRequested {
				request_id: request.id(),
				app_name,
				stream_key: stream_key.to_owned(),
				mode,
			};
			(request, event)
		} else {
			let start_at = match arguments.next() {
				Some(Value::Number(-1.0)) => PlayStartValue::LiveOnly,
				Some(Value::Number(x)) if x >= 0.0 => PlayStartValue::StartTimeInSeconds(x as u32),
				_ => PlayStartValue::LiveOrRecorded,
			};
			let duration = match arguments.next() {
				Some(Value::Number(x)) if x >= 0.0 => Some(x as u32),
				_ => None,
			};
			let reset = matches!(arguments.next(), Some(Value::Boolean(true)));
			let request = OutstandingRequest::PlayRequested {
				stream_key: stream_key.to_owned(),
				stream_id,
			};
			let event = ServerSessionEvent::PlayStreamRequested {
				request_id: request.id(),
				app_name,
				stream_key: stream_key.to_owned(),
				start_at,
				duration,
				reset,
				stream_id,
			};
			(request, event)
		};
		stream.current_state = StreamState::Requested;
		self.request = Some(request);
		Ok(vec![ServerSessionResult::RaisedEvent(event)])
	}

	/// Raise a data message on the publishing stream with its payload, so the caller can
	/// carry or count it; anything else is raised without one.
	fn handle_amf0_data(&self, payload: &MessagePayload) -> Vec<ServerSessionResult> {
		let event = match self.publishing(payload.message_stream_id) {
			Some((app_name, stream_key)) => ServerSessionEvent::DataReceived {
				app_name,
				stream_key,
				data: payload.data.clone(),
				timestamp: payload.timestamp,
			},
			None => ServerSessionEvent::UnhandleableAmf0Data {},
		};
		vec![ServerSessionResult::RaisedEvent(event)]
	}

	fn media_event(
		&self,
		stream_id: u32,
		event: impl FnOnce(String, String) -> ServerSessionEvent,
	) -> Vec<ServerSessionResult> {
		match self.publishing(stream_id) {
			Some((app, key)) => vec![ServerSessionResult::RaisedEvent(event(app, key))],
			None => Vec::new(),
		}
	}

	/// The app and stream key `stream_id` is publishing, if it is the publishing stream.
	fn publishing(&self, stream_id: u32) -> Option<(String, String)> {
		let app_name = self.app_name()?;
		match &self.active_stream.as_ref().filter(|_| stream_id == 1)?.current_state {
			StreamState::Publishing { stream_key, .. } => Some((app_name, stream_key.clone())),
			_ => None,
		}
	}

	fn handle_user_control(
		&mut self,
		event: UserControlEvent,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		match event {
			UserControlEvent::PingRequest(timestamp) => Ok(vec![ServerSessionResult::OutboundResponse(
				self.pong(timestamp, outbound_timestamp)?,
			)]),

			UserControlEvent::PingResponse(timestamp) => {
				let event = ServerSessionEvent::PingResponseReceived { timestamp };
				Ok(vec![ServerSessionResult::RaisedEvent(event)])
			}

			_ => Ok(Vec::new()),
		}
	}

	/// The app name a connect accepted, while connected.
	fn app_name(&self) -> Option<String> {
		match &self.current_state {
			SessionState::Connected { app_name } => Some(app_name.clone()),
			SessionState::Started | SessionState::Completed => None,
		}
	}

	fn accept_connection_request(
		&mut self,
		app_name: String,
		transaction_id: f64,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		self.current_state = SessionState::Connected {
			app_name: app_name.clone(),
		};

		let mut command_object_properties = HashMap::new();
		command_object_properties.insert("fmsVer".to_string(), Amf0Value::Utf8String(self.fms_version.clone()));
		command_object_properties.insert("capabilities".to_string(), Amf0Value::Number(31.0));
		command_object_properties.extend(self.connect_response_properties.clone());

		let description = "Successfully connected on app: ".to_string() + &app_name;
		let mut additional_properties =
			create_status_object("status", "NetConnection.Connect.Success", description.as_ref());
		additional_properties.insert("objectEncoding".to_string(), Amf0Value::Number(self.object_encoding));

		let message = RtmpMessage::Amf0Command {
			command_name: "_result".to_string(),
			transaction_id,
			command_object: Amf0Value::Object(command_object_properties),
			additional_arguments: vec![Amf0Value::Object(additional_properties)],
		};

		let packet = self.send(message, outbound_timestamp, 0, false, false)?;

		Ok(vec![ServerSessionResult::OutboundResponse(packet)])
	}

	fn accept_publish_request(
		&mut self,
		stream_id: u32,
		stream_key: String,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		match self.active_stream.as_mut().filter(|_| stream_id == 1) {
			Some(active_stream) => {
				active_stream.current_state = StreamState::Publishing {
					stream_key: stream_key.clone(),
				};
			}

			None => {
				return Err(ServerSessionError::ActionAttemptedOnInactiveStream {
					action: "publish".to_string(),
					stream_id,
				});
			}
		};

		let description = format!("Successfully started publishing on stream key {}", stream_key);

		let stream_begin_message = RtmpMessage::UserControl(UserControlEvent::StreamBegin(stream_id));

		let stream_begin_packet = self.send(stream_begin_message, outbound_timestamp, stream_id, false, false)?;

		let status_object = create_status_object("status", "NetStream.Publish.Start", description.as_ref());
		let publish_start_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(status_object)],
		};

		let publish_packet = self.send(publish_start_message, outbound_timestamp, stream_id, false, false)?;

		Ok(vec![
			ServerSessionResult::OutboundResponse(stream_begin_packet),
			ServerSessionResult::OutboundResponse(publish_packet),
		])
	}

	fn accept_play_request(
		&mut self,
		stream_id: u32,
		stream_key: String,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Vec<ServerSessionResult>, ServerSessionError> {
		match self.active_stream.as_mut().filter(|_| stream_id == 1) {
			Some(active_stream) => {
				active_stream.current_state = StreamState::Playing {
					stream_key: stream_key.clone(),
				};
			}

			None => {
				return Err(ServerSessionError::ActionAttemptedOnInactiveStream {
					action: "play".to_string(),
					stream_id,
				});
			}
		}

		let reset_status_object = create_status_object("status", "NetStream.Play.Reset", "Reset stream");
		let reset_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(reset_status_object)],
		};

		let stream_begin_message = RtmpMessage::UserControl(UserControlEvent::StreamBegin(stream_id));

		let description = format!("Successfully started playback on stream key {}", stream_key);
		let start_status_object = create_status_object("status", "NetStream.Play.Start", description.as_ref());
		let start_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(start_status_object)],
		};

		let data1_message = RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("|RtmpSampleAccess".to_string()),
				Amf0Value::Boolean(false),
				Amf0Value::Boolean(false),
			],
		};

		let mut data_start_properties = HashMap::new();
		data_start_properties.insert(
			"code".to_string(),
			Amf0Value::Utf8String("NetStream.Data.Start".to_string()),
		);

		let data2_message = RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("onStatus".to_string()),
				Amf0Value::Object(data_start_properties),
			],
		};

		// Chunk headers can refer to earlier packets, so serialize in send order.
		let reset_packet = self.send(reset_message, outbound_timestamp, stream_id, false, false)?;

		let stream_begin_packet = self.send(stream_begin_message, outbound_timestamp, stream_id, false, false)?;

		let start_packet = self.send(start_message, outbound_timestamp, stream_id, false, false)?;

		let data1_packet = self.send(data1_message, outbound_timestamp, stream_id, false, false)?;

		let data2_packet = self.send(data2_message, outbound_timestamp, stream_id, false, false)?;

		Ok(vec![
			ServerSessionResult::OutboundResponse(reset_packet),
			ServerSessionResult::OutboundResponse(stream_begin_packet),
			ServerSessionResult::OutboundResponse(start_packet),
			ServerSessionResult::OutboundResponse(data1_packet),
			ServerSessionResult::OutboundResponse(data2_packet),
		])
	}

	fn create_success_response(
		&mut self,
		transaction_id: f64,
		command_object: Amf0Value,
		additional_arguments: Vec<Amf0Value>,
		stream_id: u32,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Packet, ServerSessionError> {
		let message = RtmpMessage::Amf0Command {
			command_name: "_result".to_string(),
			transaction_id,
			command_object,
			additional_arguments,
		};

		self.send(message, outbound_timestamp, stream_id, false, false)
	}

	fn create_error_response(
		&mut self,
		transaction_id: f64,
		command_object: Amf0Value,
		additional_arguments: Vec<Amf0Value>,
		stream_id: u32,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Packet, ServerSessionError> {
		let message = RtmpMessage::Amf0Command {
			command_name: "_error".to_string(),
			transaction_id,
			command_object,
			additional_arguments,
		};

		self.send(message, outbound_timestamp, stream_id, false, false)
	}

	fn create_error_packet(
		&mut self,
		code: &str,
		description: &str,
		transaction_id: f64,
		stream_id: u32,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Packet, ServerSessionError> {
		let status_object = create_status_object("_error", code, description);
		let packet = self.create_error_response(
			transaction_id,
			Amf0Value::Null,
			vec![Amf0Value::Object(status_object)],
			stream_id,
			outbound_timestamp,
		)?;
		Ok(packet)
	}
}

fn create_status_object(level: &str, code: &str, description: &str) -> HashMap<String, Amf0Value> {
	let mut properties = HashMap::new();
	properties.insert("level".to_string(), Amf0Value::Utf8String(level.to_string()));
	properties.insert("code".to_string(), Amf0Value::Utf8String(code.to_string()));
	properties.insert(
		"description".to_string(),
		Amf0Value::Utf8String(description.to_string()),
	);
	properties
}

#[cfg(test)]
mod clock_tests {
	use super::*;

	#[test]
	fn ping_timestamps_follow_elapsed_across_wrap() {
		let (mut session, initial) = ServerSession::new(ServerSessionConfig::new()).unwrap();
		let mut decoder = ChunkDeserializer::new();

		for result in initial {
			let ServerSessionResult::OutboundResponse(packet) = result else {
				panic!("expected a setup packet");
			};
			let payload = decoder.get_next_message(&packet.bytes).unwrap().unwrap();
			assert_eq!(payload.timestamp.value, 0);
			if let RtmpMessage::SetChunkSize { size } = payload.decode_for_test().unwrap() {
				decoder.set_max_chunk_size(size as usize).unwrap();
			}
		}

		for (elapsed_ms, expected) in [((1 << 32) - 1, u32::MAX), ((1 << 32) + 1, 1)] {
			let (packet, timestamp) = session.send_ping_request(Duration::from_millis(elapsed_ms)).unwrap();
			let payload = decoder.get_next_message(&packet.bytes).unwrap().unwrap();
			assert_eq!(timestamp.value, expected);
			assert_eq!(payload.timestamp.value, expected);
			assert!(matches!(
				payload.to_rtmp_message().unwrap(),
				RtmpMessage::UserControl(UserControlEvent::PingRequest(ping_timestamp))
					if ping_timestamp.value == expected
			));
		}
	}
}

#[cfg(test)]
mod ack_tests {
	use super::*;

	/// A peer's maximal window is reached past 2^32 bytes received, and the ack carries the
	/// cumulative count modulo 2^32.
	#[test]
	fn maximal_window_acks_the_cumulative_count() {
		let mut session = ServerSession::new(ServerSessionConfig::new()).unwrap().0;
		session.connection.peer_window_ack_size = Some(u32::MAX);
		session.connection.bytes_received = (1 << 32) + 5;
		session.connection.bytes_received_at_last_ack = 8;
		// Two bytes of an incomplete chunk header: no message, only the ack.
		let results = session.handle_input(&[0x03, 0x00], Duration::ZERO).unwrap();
		let [ServerSessionResult::OutboundResponse(packet)] = results.as_slice() else {
			panic!("expected only an ack, got {results:?}");
		};
		assert_eq!(session.connection.bytes_received_at_last_ack, (1 << 32) + 7);
		// The ack's 4-byte payload ends the packet and carries the cumulative count modulo 2^32:
		// (2^32 + 5 + 2) mod 2^32.
		assert!(packet.bytes.ends_with(&7u32.to_be_bytes()), "{:?}", packet.bytes);
	}

	/// A window that arrives in the same read as the bytes it covers still acknowledges them.
	#[test]
	fn window_in_the_same_read_counts_it() {
		let mut session = ServerSession::new(ServerSessionConfig::new()).unwrap().0;
		let payload = RtmpMessage::WindowAcknowledgement { size: 1 }
			.into_message_payload(crate::time::RtmpTimestamp::new(0), 0)
			.unwrap();
		let packet = crate::chunk_io::ChunkSerializer::new()
			.serialize(&payload, false, false)
			.unwrap();
		let results = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
		let Some(ServerSessionResult::OutboundResponse(ack)) = results.last() else {
			panic!("expected an ack, got {results:?}");
		};
		let received = u32::try_from(packet.bytes.len()).unwrap();
		assert!(ack.bytes.ends_with(&received.to_be_bytes()), "{:?}", ack.bytes);
	}
}
