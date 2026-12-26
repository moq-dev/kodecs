//! The `session` target: a peer's bytes through a whole server or client connection.

use super::{CAPTURES, Seed, reads};
use crate::amf0::Amf0Value;
use crate::chunk_io::ChunkSerializer;
use crate::client::{self, Client};
use crate::drive::client::{Seen as ClientSeen, drive as dial};
use crate::drive::server::{Answer, Seen as ServerSeen, drive as serve};
use crate::drive::{Outcome, Replies, SEED};
use crate::handshake::Handshake;
use crate::messages::{PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::server::{self, Server};
use crate::time::RtmpTimestamp;
use std::collections::BTreeSet;
use std::fmt::Debug;

/// A peer's bytes through a whole connection.
///
/// The first byte modulo 3 picks our side: a server, a client that plays, or a client that
/// publishes. The quotient modulo 4 picks how a server answers the request: 0 accepts it, 1
/// rejects it, 2 accepts it and finishes a playback, and 3 reads on before accepting it. On 2 a
/// client finishes its publish once accepted. The second byte sets how the rest splits into
/// reads, with 0 keeping it whole, which must not change what either end sees unless the whole read
/// exceeds the protocol-reply queue limit. Returns whether the connection never failed.
pub fn session(data: &[u8]) -> bool {
	run(data, &mut BTreeSet::new())
}

/// A path a run reached. The seeds reach every one between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Milestone {
	/// Publishing or playing.
	Streaming,
	/// Our server rejected a request, or the server refused ours.
	Refused,
	/// We finished the stream.
	Finished,
	/// The peer ended the stream, or withdrew its request for one.
	Ended,
	/// The peer advertised Enhanced RTMP capabilities.
	Enhanced,
	/// The peer set a bandwidth limit.
	PeerBandwidth,
}

/// Every [`Milestone`].
#[cfg(test)]
pub(super) const MILESTONES: [Milestone; 6] = [
	Milestone::Streaming,
	Milestone::Refused,
	Milestone::Finished,
	Milestone::Ended,
	Milestone::Enhanced,
	Milestone::PeerBandwidth,
];

/// [`session`]'s body, recording each path it reaches in `reached`.
pub(super) fn run(data: &[u8], reached: &mut BTreeSet<Milestone>) -> bool {
	let [mode, split, input @ ..] = data else {
		return false;
	};
	let answer = [Answer::Accept, Answer::Reject, Answer::Finish, Answer::Wait][usize::from(mode / 3 % 4)];
	let finish = answer == Answer::Finish;
	match mode % 3 {
		0 => {
			let seen = split_alike(
				*split,
				reached,
				|seen| matches!(seen, ServerSeen::Error(error) if error.contains("pending replies")),
				|split| {
					let server = Server::new(server::Config::default(), SEED);
					serve(server, reads(split, input), answer)
				},
			);
			let mut failed = false;
			for seen in seen {
				match seen {
					ServerSeen::Publish(connect, ..) | ServerSeen::Play(connect, ..) => {
						if connect.caps_ex != 0 {
							reached.insert(Milestone::Enhanced);
						}
						if answer != Answer::Reject {
							reached.insert(Milestone::Streaming);
						}
					}
					ServerSeen::Rejected => drop(reached.insert(Milestone::Refused)),
					ServerSeen::Finished => drop(reached.insert(Milestone::Finished)),
					ServerSeen::Closed | ServerSeen::Message(server::Message::End) => {
						reached.insert(Milestone::Ended);
					}
					ServerSeen::Message(_) => {}
					ServerSeen::Error(_) => failed = true,
				}
			}
			!failed
		}
		mode => {
			let config = client::Config::default;
			let seen = split_alike(
				*split,
				reached,
				|seen| matches!(seen, ClientSeen::Error(error) if error.contains("pending replies")),
				|split| match mode {
					1 => dial(
						Client::play(config(), "live", "stream", SEED),
						reads(split, input),
						finish,
					),
					_ => dial(
						Client::publish(config(), "live", "stream", SEED),
						reads(split, input),
						finish,
					),
				},
			);
			let mut failed = false;
			for seen in seen {
				match seen {
					ClientSeen::Ready(connected) => {
						reached.insert(Milestone::Streaming);
						if connected.caps_ex != 0 {
							reached.insert(Milestone::Enhanced);
						}
					}
					ClientSeen::Refused(_) => drop(reached.insert(Milestone::Refused)),
					ClientSeen::Finished => drop(reached.insert(Milestone::Finished)),
					ClientSeen::Message(client::Message::End) => drop(reached.insert(Milestone::Ended)),
					ClientSeen::Message(_) => {}
					ClientSeen::Error(_) => failed = true,
				}
			}
			!failed
		}
	}
}

/// Drives the input in the reads `split` seeds, checking that one whole read does the same.
fn split_alike<S: Debug + PartialEq>(
	split: u8,
	reached: &mut BTreeSet<Milestone>,
	is_reply_limit: impl Fn(&S) -> bool,
	drive: impl Fn(u8) -> Outcome<S>,
) -> Vec<S> {
	let outcome = drive(split);
	if split != 0 {
		let whole = drive(0);
		if !whole.seen.iter().any(&is_reply_limit) {
			assert_eq!(outcome, whole, "splitting the input changed the connection");
		}
	}
	let Replies { messages, .. } = &outcome.replies;
	let window = |message: &&(u32, u32, RtmpMessage)| matches!(message.2, RtmpMessage::WindowAcknowledgement { .. });
	// Each side announces its own window once, and another when the peer limits its bandwidth.
	if messages.iter().filter(window).count() > 1 {
		reached.insert(Milestone::PeerBandwidth);
	}
	outcome.seen
}

/// ffmpeg's side of each captured connection, split into small reads, and the [`scripted`] peers.
pub(super) fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	for (mode, capture) in CAPTURES {
		for split in [1, 4] {
			seeds.push(seed(*mode, split, capture));
		}
	}
	seeds.extend(scripted());
	seeds
}

/// Synthesized peers that advertise Enhanced RTMP, limit bandwidth, and close their stream
/// with `closeStream`, each with answers that between them reach every [`Milestone`].
pub(super) fn scripted() -> Vec<Seed> {
	let mut seeds = Vec::new();
	for publish in [true, false] {
		let client = client(publish);
		for answer in 0..4 {
			seeds.push(seed(3 * answer, 1, &client));
		}
		let server = server(publish);
		let mode = if publish { 2 } else { 1 };
		for answer in [0, 2] {
			seeds.push(seed(3 * answer + mode, 1, &server));
		}
	}
	seeds
}

fn seed(mode: u8, split: u8, input: &[u8]) -> Seed {
	let mut data = vec![mode, split];
	data.extend_from_slice(input);
	Seed {
		target: "session",
		data,
	}
}

/// A client's side of a connection that advertises Enhanced RTMP, limits bandwidth, publishes
/// or plays, sends a frame, and closes the stream.
pub(super) fn client(publish: bool) -> Vec<u8> {
	let command = |name: &str, transaction_id: f64, arguments: Vec<Amf0Value>| RtmpMessage::Amf0Command {
		command_name: name.into(),
		transaction_id,
		command_object: Amf0Value::Null,
		additional_arguments: arguments,
	};
	let mut messages = vec![
		(
			RtmpMessage::Amf0Command {
				command_name: "connect".into(),
				transaction_id: 1.0,
				command_object: object(&[
					("app", string("live")),
					("tcUrl", string("rtmp://localhost/live")),
					("objectEncoding", Amf0Value::Number(0.0)),
					("capsEx", Amf0Value::Number(1.0)),
					(
						"fourCcList",
						Amf0Value::StrictArray(vec![string("av01"), string("hvc1")]),
					),
					("videoFourCcInfoMap", object(&[("hvc1", Amf0Value::Number(1.0))])),
					("audioFourCcInfoMap", object(&[("Opus", Amf0Value::Number(1.0))])),
				]),
				additional_arguments: Vec::new(),
			},
			0,
		),
		(
			RtmpMessage::SetPeerBandwidth {
				size: 2_500_000,
				limit_type: PeerBandwidthLimitType::Hard,
			},
			0,
		),
		(RtmpMessage::WindowAcknowledgement { size: 2_500_000 }, 0),
		(command("createStream", 2.0, Vec::new()), 0),
	];
	if publish {
		messages.push((command("publish", 0.0, vec![string("stream"), string("live")]), 1));
		// An Enhanced RTMP HEVC sequence start.
		let data = bytes::Bytes::from_static(b"\x90hvc1\x01\x01\x60");
		messages.push((RtmpMessage::VideoData { data }, 1));
	} else {
		messages.push((command("play", 0.0, vec![string("stream"), Amf0Value::Number(-1.0)]), 1));
	}
	messages.push((command("closeStream", 0.0, Vec::new()), 1));
	connection(true, messages)
}

/// A server's side of a connection that limits bandwidth, advertises Enhanced RTMP, and accepts
/// the client's stream.
fn server(publish: bool) -> Vec<u8> {
	let status = |code: &str| {
		object(&[
			("level", string("status")),
			("code", string(code)),
			("description", string("")),
		])
	};
	let code = if publish {
		"NetStream.Publish.Start"
	} else {
		"NetStream.Play.Start"
	};
	let mut messages = vec![
		(RtmpMessage::WindowAcknowledgement { size: 2_500_000 }, 0),
		(
			RtmpMessage::SetPeerBandwidth {
				size: 2_500_000,
				limit_type: PeerBandwidthLimitType::Hard,
			},
			0,
		),
		(
			RtmpMessage::SetPeerBandwidth {
				size: 1_000_000,
				limit_type: PeerBandwidthLimitType::Soft,
			},
			0,
		),
		(RtmpMessage::UserControl(UserControlEvent::StreamBegin(0)), 0),
		(
			RtmpMessage::Amf0Command {
				command_name: "_result".into(),
				transaction_id: 1.0,
				command_object: object(&[
					("fmsVer", string("FMS/3,0,1,123")),
					("capabilities", Amf0Value::Number(31.0)),
					("capsEx", Amf0Value::Number(1.0)),
					("videoFourCcInfoMap", object(&[("hvc1", Amf0Value::Number(5.0))])),
					("audioFourCcInfoMap", object(&[("*", Amf0Value::Number(4.0))])),
				]),
				additional_arguments: vec![status("NetConnection.Connect.Success")],
			},
			0,
		),
		(
			RtmpMessage::Amf0Command {
				command_name: "_result".into(),
				transaction_id: 2.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![Amf0Value::Number(1.0)],
			},
			0,
		),
		(
			RtmpMessage::Amf0Command {
				command_name: "onStatus".into(),
				transaction_id: 0.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![status(code)],
			},
			1,
		),
	];
	if !publish {
		let data = bytes::Bytes::from_static(b"\x90hvc1\x01\x01\x60");
		messages.push((RtmpMessage::VideoData { data }, 1));
	}
	connection(false, messages)
}

/// A peer's bytes: its handshake, a larger chunk size, then each message on its message stream.
fn connection(_client: bool, messages: Vec<(RtmpMessage, u32)>) -> Vec<u8> {
	let (_, mut bytes) = Handshake::with_seed(1).generate_outbound_p0_and_p1();
	// Packet 2 goes unverified, so any packet completes the handshake.
	bytes.extend_from_slice(&[0; 1536]);
	let mut serializer = ChunkSerializer::new();
	let timestamp = RtmpTimestamp::new(0);
	let packet = serializer
		.set_max_chunk_size(4096, timestamp)
		.expect("the chunk size is valid");
	bytes.extend(packet);
	for (message, stream_id) in messages {
		let payload = message
			.into_message_payload(timestamp, stream_id)
			.expect("the seed message serializes");
		let packet = serializer.serialize(&payload, false).expect("the seed message fits");
		bytes.extend(packet);
	}
	bytes
}

fn object(properties: &[(&str, Amf0Value)]) -> Amf0Value {
	Amf0Value::Object(
		properties
			.iter()
			.map(|(name, value)| (name.to_string(), value.clone()))
			.collect(),
	)
}

fn string(value: &str) -> Amf0Value {
	Amf0Value::Utf8String(value.into())
}
