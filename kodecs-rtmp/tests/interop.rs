//! Live interop with FFmpeg over loopback TCP: a [`Server`] and a [`ServerSession`] receiving from `ffmpeg -f flv`
//! and serving `ffmpeg -i`, and a [`Client`] and a [`ClientSession`] publishing to and playing from
//! `ffmpeg -listen 1`. They cover Enhanced RTMP (HEVC behind an `hvc1` FourCC), frames that span
//! many chunks, timestamps past the 24-bit field that need the extended one, and rejections.
//!
//! Ignored, as they need `ffmpeg` on `PATH`; run them with `just interop`, which the Nightly
//! workflow does.

// A socket and a child process run on the host's clock.
#![expect(
	clippy::disallowed_methods,
	clippy::disallowed_types,
	reason = "real sockets and processes"
)]

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kodecs_rtmp::client::{self, Role};
use kodecs_rtmp::handshake::{Handshake, HandshakeInProgress, HandshakeStep, PeerType};
use kodecs_rtmp::server::{Config, Connect, Message, Request, Step};
use kodecs_rtmp::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionEvent, ClientSessionResult, PublishMode,
	ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use kodecs_rtmp::time::RtmpTimestamp;
use kodecs_rtmp::{Client, Server};

/// How long any one peer may take; a hung one fails the test rather than the job.
const TIMEOUT: Duration = Duration::from_secs(60);
/// The largest timestamp the chunk header's 24-bit field holds; one past it needs the extended one.
const EXTENDED: u32 = 0xff_ffff;
const FLV_AUDIO: u8 = 8;
const FLV_VIDEO: u8 = 9;

/// An FFmpeg process, killed if the test ends before it does.
struct Ffmpeg(Child);

impl Ffmpeg {
	fn spawn(args: &[&str]) -> Self {
		let child = Command::new("ffmpeg")
			.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
			.args(args)
			.stdin(Stdio::null())
			.spawn()
			.expect("ffmpeg is on PATH");
		Self(child)
	}

	/// Whether it exited successfully, within [`TIMEOUT`].
	fn wait(mut self) -> bool {
		let deadline = Instant::now() + TIMEOUT;
		loop {
			if let Some(status) = self.0.try_wait().unwrap() {
				return status.success();
			}
			assert!(Instant::now() < deadline, "ffmpeg ran past {TIMEOUT:?}");
			std::thread::sleep(Duration::from_millis(20));
		}
	}
}

impl Drop for Ffmpeg {
	fn drop(&mut self) {
		let _ = self.0.kill();
		let _ = self.0.wait();
	}
}

fn run_ffmpeg(args: &[&str]) {
	assert!(Ffmpeg::spawn(args).wait(), "ffmpeg {args:?} failed");
}

/// An empty directory for one test's files.
fn scratch(name: &str) -> PathBuf {
	let dir = std::env::temp_dir().join(format!("kodecs-rtmp-interop-{}-{name}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	dir
}

fn path(path: &Path) -> &str {
	path.to_str().unwrap()
}

/// Two seconds of 640x360 test pattern and a tone, as FLV. `video` names the encoder; keyframes
/// at this size run past one 4096-byte chunk.
fn source(dir: &Path, video: &str) -> PathBuf {
	let out = dir.join(format!("source-{video}.flv"));
	run_ffmpeg(&[
		"-f",
		"lavfi",
		"-i",
		"testsrc2=size=640x360:rate=30:duration=2",
		"-f",
		"lavfi",
		"-i",
		"sine=frequency=440:sample_rate=48000:duration=2",
		"-c:v",
		video,
		"-g",
		"30",
		"-b:v",
		"2M",
		"-c:a",
		"aac",
		"-f",
		"flv",
		path(&out),
	]);
	out
}

#[derive(Clone, Debug, PartialEq)]
struct Tag {
	kind: u8,
	timestamp: u32,
	data: Bytes,
}

/// The audio and video tags of an FLV file.
fn tags(file: &Path) -> Vec<Tag> {
	let bytes = std::fs::read(file).unwrap();
	assert_eq!(&bytes[..3], b"FLV", "{} is not FLV", file.display());
	let mut at = u32::from_be_bytes(bytes[5..9].try_into().unwrap()) as usize + 4;
	let mut tags = Vec::new();
	while at + 11 <= bytes.len() {
		let header = &bytes[at..at + 11];
		let length = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
		let timestamp = u32::from_be_bytes([header[7], header[4], header[5], header[6]]);
		let data = Bytes::copy_from_slice(&bytes[at + 11..at + 11 + length]);
		if matches!(header[0], FLV_AUDIO | FLV_VIDEO) {
			tags.push(Tag {
				kind: header[0],
				timestamp,
				data,
			});
		}
		at += 11 + length + 4;
	}
	tags
}

/// `tags` shifted past the 24-bit timestamp field, all but the codec configuration (packet type
/// 0), which stays at zero as FFmpeg's muxer writes it. The first frame then follows a delta
/// too large for the field, so its header and every continuation chunk carry the extended one.
fn extended(tags: Vec<Tag>) -> Vec<Tag> {
	tags.into_iter()
		.map(|tag| match tag.data[1] {
			0 => tag,
			_ => Tag {
				timestamp: tag.timestamp + EXTENDED + 1,
				..tag
			},
		})
		.collect()
}

fn video(tags: &[Tag]) -> Vec<&Tag> {
	tags.iter().filter(|tag| tag.kind == FLV_VIDEO).collect()
}

/// A free loopback port for a peer that listens.
fn free_port() -> u16 {
	TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Connect to a peer that is still starting to listen.
fn connect(port: u16) -> TcpStream {
	let deadline = Instant::now() + TIMEOUT;
	loop {
		match TcpStream::connect(("127.0.0.1", port)) {
			Ok(stream) => {
				stream.set_read_timeout(Some(TIMEOUT)).unwrap();
				stream.set_write_timeout(Some(TIMEOUT)).unwrap();
				return stream;
			}
			Err(error) if Instant::now() < deadline && error.kind() == ErrorKind::ConnectionRefused => {
				std::thread::sleep(Duration::from_millis(20));
			}
			Err(error) => panic!("connecting to port {port}: {error}"),
		}
	}
}

fn accept(listener: &TcpListener) -> TcpStream {
	listener.set_nonblocking(true).unwrap();
	let deadline = Instant::now() + TIMEOUT;
	loop {
		match listener.accept() {
			Ok((stream, _)) => {
				stream.set_nonblocking(false).unwrap();
				stream.set_read_timeout(Some(TIMEOUT)).unwrap();
				stream.set_write_timeout(Some(TIMEOUT)).unwrap();
				return stream;
			}
			Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
				std::thread::sleep(Duration::from_millis(20));
			}
			Err(error) => panic!("accepting: {error}"),
		}
	}
}

/// One read, or `None` once the peer closes.
fn read(stream: &mut TcpStream) -> Option<Vec<u8>> {
	let mut buffer = vec![0; 65536];
	match stream.read(&mut buffer) {
		Ok(0) => None,
		Ok(length) => Some(buffer[..length].to_vec()),
		Err(error) if error.kind() == ErrorKind::ConnectionReset => None,
		Err(error) => panic!("reading: {error}"),
	}
}

/// Run the handshake as `peer`, returning the bytes that followed it.
fn handshake(stream: &mut TcpStream, peer: PeerType) -> Vec<u8> {
	enum Phase {
		Initial(Handshake),
		InProgress(HandshakeInProgress),
	}
	let mut phase = match peer {
		PeerType::Client => {
			let (handshake, c0c1) = Handshake::new(peer).generate_outbound_p0_and_p1();
			stream.write_all(&c0c1).unwrap();
			Phase::InProgress(HandshakeInProgress::WaitingForP0(handshake))
		}
		PeerType::Server => Phase::Initial(Handshake::new(peer)),
	};
	loop {
		let bytes = read(stream).expect("the peer closed during the handshake");
		let step = match phase {
			Phase::Initial(handshake) => handshake.process_bytes(&bytes),
			Phase::InProgress(handshake) => handshake.process_bytes(&bytes),
		}
		.expect("the handshake succeeds");
		match step {
			HandshakeStep::InProgress {
				handshake,
				response_bytes,
			} => {
				stream.write_all(&response_bytes).unwrap();
				phase = Phase::InProgress(handshake);
			}
			HandshakeStep::Completed {
				response_bytes,
				remaining_bytes,
			} => {
				stream.write_all(&response_bytes).unwrap();
				return remaining_bytes;
			}
		}
	}
}

/// Close our side, then read until the peer closes too, so nothing it sent goes unread and
/// resets the connection.
fn finish(mut stream: TcpStream) {
	stream.shutdown(Shutdown::Write).unwrap();
	while read(&mut stream).is_some() {}
}

/// How the server answers each request.
#[derive(Clone, Copy)]
struct Policy {
	connect: bool,
	publish: bool,
	play: bool,
}

const ACCEPT: Policy = Policy {
	connect: true,
	publish: true,
	play: true,
};

/// What a server session saw.
#[derive(Default)]
struct Served {
	events: Vec<ServerSessionEvent>,
	media: Vec<Tag>,
}

/// Serve one connection with a [`ServerSession`] under `policy`, playing `tags` to a player.
fn serve(mut stream: TcpStream, policy: Policy, tags: &[Tag]) -> Served {
	let start = Instant::now();
	let mut served = Served::default();
	let remaining = handshake(&mut stream, PeerType::Server);
	let (session, results) = ServerSession::new(ServerSessionConfig::new()).unwrap();
	let mut session = Some(ServerSessionAny::from(session));
	let mut pending = VecDeque::from(results);
	let mut input = Some(remaining);
	while let Some(bytes) = input.take().or_else(|| read(&mut stream)) {
		let Some(current) = session.take() else { break };
		let (next, results) = current.handle_input(&bytes, start.elapsed()).unwrap();
		let mut next = next;
		pending.extend(results);
		while let Some(result) = pending.pop_front() {
			let elapsed = start.elapsed();
			let event = match result {
				ServerSessionResult::OutboundResponse(packet) => {
					stream.write_all(&packet.bytes).unwrap();
					continue;
				}
				ServerSessionResult::RaisedEvent(event) => event,
				ServerSessionResult::UnhandleableMessageReceived(_) => continue,
			};
			match &event {
				ServerSessionEvent::VideoDataReceived { data, timestamp, .. } => served.media.push(Tag {
					kind: FLV_VIDEO,
					timestamp: timestamp.value,
					data: data.clone(),
				}),
				ServerSessionEvent::AudioDataReceived { data, timestamp, .. } => served.media.push(Tag {
					kind: FLV_AUDIO,
					timestamp: timestamp.value,
					data: data.clone(),
				}),
				_ => {}
			}
			next = match (&event, next) {
				(ServerSessionEvent::ConnectionRequested { .. }, ServerSessionAny::ConnectRequested(s)) => {
					if policy.connect {
						let (s, results) = s.accept_connect(elapsed).unwrap();
						pending.extend(results);
						s.into()
					} else {
						let (s, results) = s
							.reject_connect("NetConnection.Connect.Rejected", "refused", elapsed)
							.unwrap();
						pending.extend(results);
						s.into()
					}
				}
				(ServerSessionEvent::PublishStreamRequested { .. }, ServerSessionAny::PublishRequested(s)) => {
					if policy.publish {
						let (s, results) = s.accept_publish(elapsed).unwrap();
						pending.extend(results);
						s.into()
					} else {
						let (s, results) = s
							.reject_publish("NetStream.Publish.BadName", "refused", elapsed)
							.unwrap();
						pending.extend(results);
						s.into()
					}
				}
				(ServerSessionEvent::PlayStreamRequested { .. }, ServerSessionAny::PlayRequested(s)) => {
					if policy.play {
						let (mut s, results) = s.accept_play(elapsed).unwrap();
						for result in results {
							if let ServerSessionResult::OutboundResponse(packet) = result {
								stream.write_all(&packet.bytes).unwrap();
							}
						}
						for tag in tags {
							let timestamp = RtmpTimestamp::new(tag.timestamp);
							let packet = match tag.kind {
								FLV_VIDEO => s.send_video_data(tag.data.clone(), timestamp, false),
								_ => s.send_audio_data(tag.data.clone(), timestamp, false),
							}
							.unwrap();
							stream.write_all(&packet.bytes).unwrap();
						}
						let (s, packet) = s.finish_playing(start.elapsed()).unwrap();
						stream.write_all(&packet.bytes).unwrap();
						served.events.push(event);
						drop(s);
						finish(stream);
						return served;
					} else {
						let (s, results) = s
							.reject_play("NetStream.Play.StreamNotFound", "refused", elapsed)
							.unwrap();
						pending.extend(results);
						s.into()
					}
				}
				(_, next) => next,
			};
			served.events.push(event);
		}
		session = Some(next);
	}
	served
}

/// Publish H.264 and AAC to a [`ServerSession`] with timestamps that start past the 24-bit
/// field, so every chunk header carries the extended timestamp.
#[test]
#[ignore = "requires ffmpeg"]
fn server_receives_from_an_ffmpeg_publisher() {
	let dir = scratch("server-receives");
	let source = source(&dir, "libx264");
	let listener = TcpListener::bind("127.0.0.1:0").unwrap();
	let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
	// Shifts every timestamp about 4.7 hours in, past the 24-bit field.
	let publisher = Ffmpeg::spawn(&[
		"-i",
		path(&source),
		"-c",
		"copy",
		"-output_ts_offset",
		"16800",
		"-f",
		"flv",
		&url,
	]);
	let served = serve(accept(&listener), ACCEPT, &[]);
	assert!(publisher.wait(), "ffmpeg failed to publish");

	assert!(served.events.iter().any(|event| matches!(
		event,
		ServerSessionEvent::ConnectionRequested { app_name, .. } if app_name == "live"
	)));
	assert!(served.events.iter().any(|event| matches!(
		event,
		ServerSessionEvent::PublishStreamRequested { stream_key, .. } if stream_key == "stream"
	)));
	assert!(
		served
			.events
			.iter()
			.any(|event| matches!(event, ServerSessionEvent::DataReceived { .. })),
		"no onMetaData"
	);
	let sent = tags(&source);
	assert_eq!(
		video(&served.media).len(),
		video(&sent).len(),
		"every video frame arrived"
	);
	assert_eq!(served.media.len(), sent.len(), "every audio and video frame arrived");
	// Copied, so the bodies arrive as the file holds them, the AVC sequence header first.
	for (received, sent) in served.media.iter().zip(&sent) {
		assert_eq!((received.kind, &received.data), (sent.kind, &sent.data));
		// The muxer writes the AVC and AAC configuration, packet type 0, at time zero.
		if received.data[1] != 0 {
			assert!(
				received.timestamp > EXTENDED,
				"{} fits the 24-bit field",
				received.timestamp
			);
		}
	}
	assert!(
		served.media.iter().any(|tag| tag.data.len() > 4096),
		"no frame spans more than one chunk"
	);
}

/// FFmpeg publishes HEVC as Enhanced RTMP: an `hvc1` FourCC behind the extended video header,
/// advertised in `connect`.
#[test]
#[ignore = "requires ffmpeg"]
fn server_receives_enhanced_rtmp_hevc() {
	let dir = scratch("enhanced");
	let source = source(&dir, "libx265");
	let listener = TcpListener::bind("127.0.0.1:0").unwrap();
	let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
	let publisher = Ffmpeg::spawn(&[
		"-i",
		path(&source),
		"-c",
		"copy",
		"-rtmp_enhanced_codecs",
		"hvc1",
		"-f",
		"flv",
		&url,
	]);
	let served = serve(accept(&listener), ACCEPT, &[]);
	assert!(publisher.wait(), "ffmpeg failed to publish");

	let fourccs = served.events.iter().find_map(|event| match event {
		ServerSessionEvent::ConnectionRequested { video_fourccs, .. } => Some(video_fourccs.clone()),
		_ => None,
	});
	let fourccs = fourccs.expect("connect arrived");
	assert!(fourccs.fourccs.contains(b"hvc1"), "connect advertised {fourccs:?}");
	let frames = video(&served.media);
	assert_eq!(frames.len(), video(&tags(&source)).len());
	for frame in frames {
		// The IsExHeader bit, then the FourCC after the packet type byte.
		assert_ne!(frame.data[0] & 0x80, 0, "a legacy video header");
		assert_eq!(&frame.data[1..5], b"hvc1");
	}
}

/// Serve an FLV file's frames to `ffmpeg -i`, which writes them to a file of its own.
#[test]
#[ignore = "requires ffmpeg"]
fn server_serves_an_ffmpeg_player() {
	let dir = scratch("server-serves");
	let source = source(&dir, "libx264");
	let sent = extended(tags(&source));
	let played = dir.join("played.flv");
	let listener = TcpListener::bind("127.0.0.1:0").unwrap();
	let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
	let player = Ffmpeg::spawn(&["-i", &url, "-c", "copy", "-f", "flv", path(&played)]);
	let served = serve(accept(&listener), ACCEPT, &sent);
	assert!(player.wait(), "ffmpeg failed to play");

	assert!(served.events.iter().any(|event| matches!(
		event,
		ServerSessionEvent::PlayStreamRequested { stream_key, .. } if stream_key == "stream"
	)));
	let received = tags(&played);
	assert_eq!(video(&received).len(), video(&sent).len(), "every video frame played");
	for (received, sent) in video(&received).iter().zip(video(&sent)) {
		assert_eq!(received.data, sent.data);
	}
}

/// A refused `connect`, `publish`, or `play` makes FFmpeg give up with an error.
#[test]
#[ignore = "requires ffmpeg"]
fn ffmpeg_gives_up_when_the_server_refuses() {
	let dir = scratch("refusals");
	let source = source(&dir, "libx264");
	for (policy, play) in [
		(
			Policy {
				connect: false,
				..ACCEPT
			},
			false,
		),
		(
			Policy {
				publish: false,
				..ACCEPT
			},
			false,
		),
		(Policy { play: false, ..ACCEPT }, true),
	] {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
		let out = dir.join("out.flv");
		let peer = match play {
			false => Ffmpeg::spawn(&["-i", path(&source), "-c", "copy", "-f", "flv", &url]),
			true => Ffmpeg::spawn(&["-i", &url, "-c", "copy", "-f", "flv", path(&out)]),
		};
		let served = serve(accept(&listener), policy, &[]);
		assert!(!peer.wait(), "ffmpeg succeeded though refused");
		assert!(served.media.is_empty());
	}
}

/// What a [`Server`] saw of one client.
struct Hosted {
	connect: Connect,
	stream_key: String,
	/// What a publisher sent, [`Message::End`] included.
	messages: Vec<Message>,
}

impl Hosted {
	fn media(&self) -> Vec<Tag> {
		let tag = |message: &Message| {
			let (kind, data, timestamp) = match message {
				Message::Video { data, timestamp } => (FLV_VIDEO, data, timestamp),
				Message::Audio { data, timestamp } => (FLV_AUDIO, data, timestamp),
				_ => return None,
			};
			Some(Tag {
				kind,
				timestamp: timestamp.value,
				data: data.clone(),
			})
		};
		self.messages.iter().filter_map(tag).collect()
	}
}

/// Writes what `io` holds.
fn flush(io: &mut kodecs_rtmp::Io, stream: &mut TcpStream) {
	let length = io.outgoing().len();
	stream.write_all(io.outgoing()).unwrap();
	io.sent(length);
}

/// Writes what `io` holds and reads once, returning whether the peer is still there.
fn exchange(io: &mut kodecs_rtmp::Io, stream: &mut TcpStream) -> bool {
	flush(io, stream);
	match read(stream) {
		Some(bytes) => {
			io.read(&bytes).unwrap();
			true
		}
		None => false,
	}
}

/// Serve one connection with a [`Server`], playing `tags` to a player, or refusing it.
fn host(mut stream: TcpStream, accept: bool, tags: &[Tag]) -> Hosted {
	let start = Instant::now();
	let mut server = Server::new(Config::default(), rand::random());
	let request = loop {
		server = match server.poll_request(start.elapsed()) {
			Step::Pending(server) => server,
			Step::Request(request) => break request,
			Step::Failed { error, .. } => panic!("the connection failed: {error}"),
		};
		assert!(exchange(server.io(), &mut stream), "the client left before its request");
	};
	let mut hosted = Hosted {
		connect: request.connect().clone(),
		stream_key: request.stream_key().to_owned(),
		messages: Vec::new(),
	};
	match request {
		Request::Publish(publish) if accept => {
			let mut publisher = publish.accept(start.elapsed()).unwrap();
			loop {
				while let Some(message) = publisher.poll_message(start.elapsed()).unwrap() {
					let end = message == Message::End;
					hosted.messages.push(message);
					if end {
						flush(publisher.io(), &mut stream);
						finish(stream);
						return hosted;
					}
				}
				if !exchange(publisher.io(), &mut stream) {
					return hosted;
				}
			}
		}
		Request::Play(play) if accept => {
			let mut player = play.accept(start.elapsed()).unwrap();
			for tag in tags {
				let timestamp = RtmpTimestamp::new(tag.timestamp);
				match tag.kind {
					FLV_VIDEO => player.send_video(tag.data.clone(), timestamp),
					_ => player.send_audio(tag.data.clone(), timestamp),
				}
				.unwrap();
				flush(player.io(), &mut stream);
			}
			flush(&mut player.finish(start.elapsed()).unwrap(), &mut stream);
		}
		Request::Publish(publish) => {
			let io = publish.reject("NetStream.Publish.Denied", "refused", start.elapsed());
			flush(&mut io.unwrap(), &mut stream);
		}
		Request::Play(play) => {
			let io = play.reject("NetStream.Play.StreamNotFound", "refused", start.elapsed());
			flush(&mut io.unwrap(), &mut stream);
		}
	}
	finish(stream);
	hosted
}

/// A [`Server`] receives H.264 with extended timestamps, and Enhanced RTMP HEVC, as the file
/// holds them, then the end of the publish.
#[test]
#[ignore = "requires ffmpeg"]
fn a_server_hands_an_ffmpeg_publisher_to_a_publisher() {
	let dir = scratch("hosts-publisher");
	for (encoder, options) in [
		("libx264", ["-output_ts_offset", "16800"]),
		("libx265", ["-rtmp_enhanced_codecs", "hvc1"]),
	] {
		let source = source(&dir, encoder);
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
		let input = ["-i", path(&source), "-c", "copy"];
		let publisher = Ffmpeg::spawn(&[&input[..], &options, &["-f", "flv", &url]].concat());
		let hosted = host(accept(&listener), true, &[]);
		assert!(publisher.wait(), "ffmpeg failed to publish");

		assert_eq!((&hosted.connect.app[..], &hosted.stream_key[..]), ("live", "stream"));
		let dialed = hosted.connect.tc_url.as_deref().expect("ffmpeg names the URL");
		assert!(url.starts_with(dialed), "{dialed}");
		assert!(
			hosted
				.messages
				.iter()
				.any(|message| matches!(message, Message::Data { .. })),
			"no onMetaData"
		);
		assert_eq!(hosted.messages.last(), Some(&Message::End));
		let (media, sent) = (hosted.media(), tags(&source));
		if encoder == "libx265" {
			assert!(hosted.connect.video_fourccs.fourccs.contains(b"hvc1"));
			// FFmpeg rewrites the video header to name the codec by its FourCC.
			assert_eq!(video(&media).len(), video(&sent).len());
			assert!(video(&media).iter().all(|tag| &tag.data[1..5] == b"hvc1"));
			continue;
		}
		assert_eq!(media.len(), sent.len(), "every frame arrived");
		for (received, sent) in media.iter().zip(&sent) {
			assert_eq!((received.kind, &received.data), (sent.kind, &sent.data));
			// The codec configuration, packet type 0, stays at time zero.
			assert!(received.data[1] == 0 || received.timestamp > EXTENDED);
		}
	}
}

/// A [`Server`] plays an FLV file's frames, with extended timestamps, to `ffmpeg -i`.
#[test]
#[ignore = "requires ffmpeg"]
fn a_server_hands_an_ffmpeg_player_to_a_player() {
	let dir = scratch("hosts-player");
	let sent = extended(tags(&source(&dir, "libx264")));
	let played = dir.join("played.flv");
	let listener = TcpListener::bind("127.0.0.1:0").unwrap();
	let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
	let player = Ffmpeg::spawn(&["-i", &url, "-c", "copy", "-f", "flv", path(&played)]);
	let hosted = host(accept(&listener), true, &sent);
	assert!(player.wait(), "ffmpeg failed to play");

	assert_eq!(hosted.stream_key, "stream");
	let received = tags(&played);
	assert_eq!(video(&received).len(), video(&sent).len(), "every video frame played");
	for (received, sent) in video(&received).iter().zip(video(&sent)) {
		assert_eq!(received.data, sent.data);
	}
}

/// FFmpeg gives up with an error when a [`Server`] refuses its publish or play.
#[test]
#[ignore = "requires ffmpeg"]
fn ffmpeg_gives_up_when_its_request_is_rejected() {
	let dir = scratch("rejections");
	let source = source(&dir, "libx264");
	for play in [false, true] {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = format!("rtmp://127.0.0.1:{}/live/stream", listener.local_addr().unwrap().port());
		let out = dir.join("out.flv");
		let (from, to) = match play {
			false => (path(&source), &url[..]),
			true => (&url[..], path(&out)),
		};
		let peer = Ffmpeg::spawn(&["-i", from, "-c", "copy", "-f", "flv", to]);
		host(accept(&listener), false, &[]);
		assert!(!peer.wait(), "ffmpeg succeeded though refused");
	}
}

/// What a client session saw.
#[derive(Default)]
struct Played {
	events: Vec<ClientSessionEvent>,
	media: Vec<Tag>,
}

/// Connect a [`ClientSession`] to `port` and publish `tags`, or play when there are none.
fn run_session(port: u16, tags: &[Tag]) -> Played {
	let start = Instant::now();
	let mut stream = connect(port);
	let mut played = Played::default();
	let remaining = handshake(&mut stream, PeerType::Client);
	let mut session = ClientSession::new(ClientSessionConfig {
		tc_url: Some(format!("rtmp://127.0.0.1:{port}/live")),
		..ClientSessionConfig::new()
	});
	let ClientSessionResult::OutboundResponse(packet) =
		session.request_connection("live".into(), start.elapsed()).unwrap()
	else {
		panic!("connecting returned no packet");
	};
	stream.write_all(&packet.bytes).unwrap();
	let mut session = Some(ClientSessionAny::from(session));
	let mut input = Some(remaining);
	while let Some(bytes) = input.take().or_else(|| read(&mut stream)) {
		let current = session.take().unwrap();
		let (mut next, results) = current.handle_input(&bytes, start.elapsed()).unwrap();
		for result in results {
			let event = match result {
				ClientSessionResult::OutboundResponse(packet) => {
					stream.write_all(&packet.bytes).unwrap();
					continue;
				}
				ClientSessionResult::RaisedEvent(event) => event,
				ClientSessionResult::UnhandleableMessageReceived(_) => continue,
			};
			match &event {
				ClientSessionEvent::ConnectionRequestAccepted { .. } => {
					let ClientSessionAny::Connected(s) = &mut next else {
						panic!("accepted in {next:?}");
					};
					let request = match tags.is_empty() {
						true => s.request_playback("stream".into(), start.elapsed()),
						false => s.request_publishing("stream".into(), PublishMode::Live, start.elapsed()),
					};
					let ClientSessionResult::OutboundResponse(packet) = request.unwrap() else {
						panic!("requesting returned no packet");
					};
					stream.write_all(&packet.bytes).unwrap();
				}
				ClientSessionEvent::PublishRequestAccepted => {
					let ClientSessionAny::Publishing(s) = &mut next else {
						panic!("publishing in {next:?}");
					};
					for tag in tags {
						let timestamp = RtmpTimestamp::new(tag.timestamp);
						let result = match tag.kind {
							FLV_VIDEO => s.publish_video_data(tag.data.clone(), timestamp, false),
							_ => s.publish_audio_data(tag.data.clone(), timestamp, false),
						};
						let ClientSessionResult::OutboundResponse(packet) = result.unwrap() else {
							panic!("publishing returned no packet");
						};
						stream.write_all(&packet.bytes).unwrap();
					}
					played.events.push(event);
					finish(stream);
					return played;
				}
				ClientSessionEvent::VideoDataReceived { data, timestamp } => played.media.push(Tag {
					kind: FLV_VIDEO,
					timestamp: timestamp.value,
					data: data.clone(),
				}),
				ClientSessionEvent::AudioDataReceived { data, timestamp } => played.media.push(Tag {
					kind: FLV_AUDIO,
					timestamp: timestamp.value,
					data: data.clone(),
				}),
				_ => {}
			}
			played.events.push(event);
		}
		session = Some(next);
	}
	played
}

/// Publish an FLV file's frames, with timestamps past the 24-bit field, to `ffmpeg -listen 1`,
/// which writes what it receives to a file.
#[test]
#[ignore = "requires ffmpeg"]
fn client_publishes_to_an_ffmpeg_listener() {
	let dir = scratch("client-publishes");
	let source = source(&dir, "libx264");
	let sent = extended(tags(&source));
	let received = dir.join("received.flv");
	let port = free_port();
	let url = format!("rtmp://127.0.0.1:{port}/live/stream");
	let listener = Ffmpeg::spawn(&["-listen", "1", "-i", &url, "-c", "copy", "-f", "flv", path(&received)]);
	let played = run_session(port, &sent);
	assert!(listener.wait(), "ffmpeg failed to receive");

	assert!(played.events.contains(&ClientSessionEvent::PublishRequestAccepted));
	let received = tags(&received);
	assert_eq!(video(&received).len(), video(&sent).len(), "every video frame arrived");
	for (received, sent) in video(&received).iter().zip(video(&sent)) {
		assert_eq!(received.data, sent.data);
	}
}

/// Play from `ffmpeg -listen 1`, which serves an FLV file.
#[test]
#[ignore = "requires ffmpeg"]
fn client_plays_from_an_ffmpeg_listener() {
	let dir = scratch("client-plays");
	let source = source(&dir, "libx264");
	let port = free_port();
	let url = format!("rtmp://127.0.0.1:{port}/live/stream");
	let server = Ffmpeg::spawn(&[
		"-re",
		"-i",
		path(&source),
		"-c",
		"copy",
		"-listen",
		"1",
		"-f",
		"flv",
		&url,
	]);
	let played = run_session(port, &[]);
	assert!(server.wait(), "ffmpeg failed to serve");

	assert!(played.events.contains(&ClientSessionEvent::PlaybackRequestAccepted));
	let sent = tags(&source);
	let frames = video(&played.media);
	assert_eq!(frames.len(), video(&sent).len(), "every video frame played");
	for (received, sent) in frames.iter().zip(video(&sent)) {
		assert_eq!(received.data, sent.data);
	}
}

/// Connects a [`Client`] to `port`, passing `ask` its configuration, until the server accepts.
fn dial<R: Role>(port: u16, start: Instant, ask: impl FnOnce(client::Config) -> Client<R>) -> (TcpStream, R) {
	let mut stream = connect(port);
	let mut config = client::Config::default();
	config.tc_url = Some(format!("rtmp://127.0.0.1:{port}/live"));
	let mut client = ask(config);
	loop {
		client = match client.poll_ready(start.elapsed()) {
			client::Step::Pending(client) => client,
			client::Step::Ready(role) => return (stream, role),
			client::Step::Refused { refusal, .. } => panic!("{refusal}"),
			client::Step::Failed { error, .. } => panic!("the connection failed: {error}"),
		};
		assert!(exchange(client.io(), &mut stream), "the server left without an answer");
	}
}

/// A [`Client`] publishes H.264 with extended timestamps, and Enhanced RTMP HEVC, to
/// `ffmpeg -listen 1`, which writes what it receives to a file.
#[test]
#[ignore = "requires ffmpeg"]
fn a_client_publishes_to_an_ffmpeg_listener() {
	let dir = scratch("dials-publisher");
	for encoder in ["libx264", "libx265"] {
		let mut sent = tags(&source(&dir, encoder));
		if encoder == "libx264" {
			sent = extended(sent);
		}
		let received = dir.join(format!("received-{encoder}.flv"));
		let port = free_port();
		let url = format!("rtmp://127.0.0.1:{port}/live/stream");
		let listener = Ffmpeg::spawn(&["-listen", "1", "-i", &url, "-c", "copy", "-f", "flv", path(&received)]);
		let start = Instant::now();
		let (mut stream, mut publisher) = dial(port, start, |config| {
			Client::publish(config, "live", "stream", rand::random())
		});
		for tag in &sent {
			let timestamp = RtmpTimestamp::new(tag.timestamp);
			match tag.kind {
				FLV_VIDEO => publisher.send_video(tag.data.clone(), timestamp),
				_ => publisher.send_audio(tag.data.clone(), timestamp),
			}
			.unwrap();
			flush(publisher.io(), &mut stream);
		}
		assert_eq!(publisher.poll_status(start.elapsed()).unwrap(), None);
		flush(&mut publisher.finish(start.elapsed()).unwrap(), &mut stream);
		finish(stream);
		assert!(listener.wait(), "ffmpeg failed to receive");

		let received = tags(&received);
		assert_eq!(video(&received).len(), video(&sent).len(), "every video frame arrived");
		for (received, sent) in video(&received).iter().zip(video(&sent)) {
			// FFmpeg writes the Enhanced RTMP metadata packet, type 4, anew.
			assert!(sent.data[0] & 0x8f == 0x84 || received.data == sent.data);
		}
	}
}

/// A [`Client`] plays every frame of an FLV file from `ffmpeg -listen 1`.
#[test]
#[ignore = "requires ffmpeg"]
fn a_client_plays_from_an_ffmpeg_listener() {
	let dir = scratch("dials-player");
	let source = source(&dir, "libx264");
	let port = free_port();
	let url = format!("rtmp://127.0.0.1:{port}/live/stream");
	let input = ["-re", "-i", path(&source), "-c", "copy", "-listen", "1", "-f", "flv"];
	let server = Ffmpeg::spawn(&[&input[..], &[&url]].concat());
	let start = Instant::now();
	let (mut stream, mut player) = dial(port, start, |config| {
		Client::play(config, "live", "stream", rand::random())
	});
	let mut media = Vec::new();
	'connection: loop {
		while let Some(message) = player.poll_message(start.elapsed()).unwrap() {
			let (kind, data, timestamp) = match message {
				client::Message::Video { data, timestamp } => (FLV_VIDEO, data, timestamp),
				client::Message::Audio { data, timestamp } => (FLV_AUDIO, data, timestamp),
				client::Message::End => break 'connection,
				_ => continue,
			};
			media.push(Tag {
				kind,
				timestamp: timestamp.value,
				data,
			});
		}
		if !exchange(player.io(), &mut stream) {
			break;
		}
	}
	drop(stream);
	assert!(server.wait(), "ffmpeg failed to serve");

	let sent = tags(&source);
	assert_eq!(video(&media).len(), video(&sent).len(), "every video frame played");
	for (received, sent) in video(&media).iter().zip(video(&sent)) {
		assert_eq!(received.data, sent.data);
	}
}
