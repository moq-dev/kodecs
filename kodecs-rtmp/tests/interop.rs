//! Live interop with FFmpeg over loopback TCP: a [`Server`] receiving from `ffmpeg -f flv` and
//! serving `ffmpeg -i`, and a [`Client`] publishing to and playing from `ffmpeg -listen 1`. They
//! cover Enhanced RTMP (HEVC behind an `hvc1` FourCC), frames that span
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

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kodecs_rtmp::client::{self, Role};
use kodecs_rtmp::server::{Config, Connect, Message, Request, Step};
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

/// Close our side, then read until the peer closes too, so nothing it sent goes unread and
/// resets the connection.
fn finish(mut stream: TcpStream) {
	stream.shutdown(Shutdown::Write).unwrap();
	while read(&mut stream).is_some() {}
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
			for frame in video(&media) {
				// The IsExHeader bit, then the FourCC after the packet type.
				assert_ne!(frame.data[0] & 0x80, 0, "a legacy video header");
				assert_eq!(&frame.data[1..5], b"hvc1");
			}
			continue;
		}
		assert_eq!(media.len(), sent.len(), "every frame arrived");
		for (received, sent) in media.iter().zip(&sent) {
			assert_eq!((received.kind, &received.data), (sent.kind, &sent.data));
			// The codec configuration, packet type 0, stays at time zero.
			assert!(received.data[1] == 0 || received.timestamp > EXTENDED);
		}
		assert!(
			media.iter().any(|tag| tag.data.len() > 4096),
			"no frame spans two chunks"
		);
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

/// A client publishes a backward timestamp step from its configuration, followed by equal-sized
/// video messages beginning after time zero, to FFmpeg. This exercises the serializer's Type 0
/// -> Type 2 hardening and backward-timestamp fallback over a real RTMP connection.
#[test]
#[ignore = "requires ffmpeg"]
fn a_client_publishes_timestamp_edges_to_an_ffmpeg_listener() {
	let dir = scratch("dials-timestamp-edges");
	let source_tags = tags(&source(&dir, "libx264"));
	let config = video(&source_tags)
		.into_iter()
		.find(|tag| tag.data.get(1) == Some(&0))
		.expect("source has an AVC configuration")
		.clone();
	let frame = video(&source_tags)
		.into_iter()
		.find(|tag| tag.data.get(1) == Some(&1))
		.expect("source has an AVC frame")
		.clone();
	let sent = std::iter::once(Tag {
		kind: FLV_VIDEO,
		timestamp: 1000,
		data: config.data,
	})
	.chain([20, 40, 60].into_iter().map(|timestamp| Tag {
		kind: FLV_VIDEO,
		timestamp,
		data: frame.data.clone(),
	}))
	.collect::<Vec<_>>();
	let received = dir.join("received.flv");
	let port = free_port();
	let url = format!("rtmp://127.0.0.1:{port}/live/stream");
	let listener = Ffmpeg::spawn(&[
		"-listen",
		"1",
		"-copyts",
		"-i",
		&url,
		"-c",
		"copy",
		"-f",
		"flv",
		path(&received),
	]);
	let start = Instant::now();
	let (mut stream, mut publisher) = dial(port, start, |config| {
		Client::publish(config, "live", "stream", rand::random())
	});
	for tag in &sent {
		publisher
			.send_video(tag.data.clone(), RtmpTimestamp::new(tag.timestamp))
			.unwrap();
		flush(publisher.io(), &mut stream);
	}
	flush(&mut publisher.finish(start.elapsed()).unwrap(), &mut stream);
	finish(stream);
	assert!(listener.wait(), "ffmpeg failed to receive timestamp edge cases");
	let received = tags(&received);
	let frame_timestamps = video(&received)
		.into_iter()
		.filter(|tag| tag.data.get(1) == Some(&1))
		.map(|tag| tag.timestamp)
		.collect::<Vec<_>>();
	assert_eq!(frame_timestamps, [20, 40, 60]);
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
