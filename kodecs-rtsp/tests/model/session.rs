//! Every bounded exchange between a [`Session`] and a server that may answer, challenge, refuse,
//! misnumber or interleave at any time, on a clock that jumps both ways.

use klaw::{Disabled, History, ReplayCx};
use kodecs_rtsp::{Credentials, Error, Event as Output, Instant, Session};
use std::time::Duration;

const URL: &str = "rtsp://camera/live";
/// The first section is not set up, so that stream numbers differ from track numbers.
const SDP: &str = "v=0\r\na=control:*\r\nm=audio 0 RTP/AVP 0\r\nm=video 0 RTP/AVP 96\r\n\
	a=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1\r\na=control:trackID=0\r\n";
/// Half the 60 second timeout the server announces.
const KEEPALIVE: u64 = 30_000;
/// A step of the clock past the next keepalive.
const STEP: u64 = 40_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// Send the request that is due.
	Transmit,
	Reply(Reply),
	/// An interleaved frame on this channel: 0 carries RTP and 1 RTCP once set up, and 9 nothing.
	Frame(u8),
	/// The connection ends inside a frame, or else inside a reply.
	Cut {
		frame: bool,
	},
	/// The caller's clock passes the next keepalive.
	Forward,
	/// The caller's clock steps back to its origin.
	Backward,
	Teardown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reply {
	Success,
	/// A success with an RTP frame written into the middle of its head.
	Spliced,
	/// 100, which answers nothing yet.
	Continue,
	Redirect,
	/// 403.
	Refused,
	/// 454, the session is gone.
	Expired,
	/// 401 with a nonce never seen before.
	Challenge {
		stale: bool,
	},
	/// 401 with the last nonce again.
	Rejected,
	/// A success for another request.
	Misnumbered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
	Describe,
	Setup,
	Play,
	Streaming,
	Keepalive,
	Teardown,
	Closed,
}

/// What a message brings about, without the payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
	Described,
	Setup,
	Playing,
	Rtp,
	Rtcp,
	Closed,
}

fn seen(output: Output) -> Seen {
	match output {
		Output::Described(description) => {
			assert_eq!(description.streams.len(), 2);
			Seen::Described
		}
		Output::Setup { stream: 1, .. } => Seen::Setup,
		Output::Playing(origins) if origins.is_empty() => Seen::Playing,
		Output::Rtp { stream: 1, payload } if payload == "abc" => Seen::Rtp,
		Output::Rtcp { stream: 1, payload } if payload == "abc" => Seen::Rtcp,
		Output::Closed => Seen::Closed,
		other => panic!("{other:?}"),
	}
}

/// The session as the README and RFC 2326 describe it, in whole messages.
struct Reference {
	phase: Phase,
	is_negotiated: bool,
	/// When the unanswered request was sent.
	sent: Option<u64>,
	sequence: u32,
	deadline: Option<u64>,
	/// The caller's clock, and the latest time it ever gave.
	now: u64,
	last: u64,
	is_stopping: bool,
	/// The credentials' nonce, by number, and how many requests used it.
	nonce: Option<u32>,
	uses: u32,
	nonces: u32,
	is_retry: bool,
	error: Option<Error>,
	is_cut: bool,
	/// Coverage.
	keepalives: u32,
	retries: u32,
	clamped: bool,
}

impl Reference {
	fn is_over(&self) -> bool {
		self.error.is_some() || self.is_cut
	}

	/// Whether `transmit` has a request.
	fn is_due(&self) -> bool {
		self.sent.is_none()
			&& match self.phase {
				Phase::Closed => false,
				Phase::Streaming => self.deadline.is_some_and(|at| self.last.max(self.now) >= at),
				_ => true,
			}
	}

	fn method(&self) -> &'static str {
		match self.phase {
			Phase::Describe => "DESCRIBE rtsp://camera/live RTSP/1.0\r\n",
			Phase::Setup => "SETUP rtsp://camera/live/trackID=0 RTSP/1.0\r\n",
			Phase::Play => "PLAY rtsp://camera/live RTSP/1.0\r\n",
			Phase::Streaming | Phase::Keepalive => "OPTIONS rtsp://camera/live RTSP/1.0\r\n",
			Phase::Teardown => "TEARDOWN rtsp://camera/live RTSP/1.0\r\n",
			Phase::Closed => unreachable!("a closed session sends nothing"),
		}
	}

	fn challenged(&mut self, model: &Model, reply: Reply) -> Result<Option<Seen>, Error> {
		// Once the server moves on from a nonce, or refuses the credentials for good.
		if model.auth == Auth::None || self.is_retry {
			return Err(Error::Status(401));
		}
		if self.nonce.is_some() {
			let rotates = matches!(self.phase, Phase::Keepalive | Phase::Teardown);
			let accepted = match reply {
				Reply::Challenge { stale } => stale || rotates,
				_ => false,
			};
			if model.auth == Auth::Basic || !accepted {
				return Err(Error::Status(401));
			}
			self.is_retry = true;
			self.retries += 1;
		}
		self.nonce = Some(self.nonces);
		self.uses = 0;
		Ok(None)
	}

	/// The server's answer arrives.
	fn reply(&mut self, model: &Model, reply: Reply) -> Result<Option<Seen>, Error> {
		if self.phase == Phase::Closed {
			return Ok(None);
		}
		let sent = self.sent.ok_or(Error::Sequence)?;
		match reply {
			Reply::Misnumbered => return Err(Error::Sequence),
			Reply::Continue => return Ok(None),
			_ => self.sent = None,
		}
		if matches!(reply, Reply::Challenge { .. } | Reply::Rejected) {
			return self.challenged(model, reply);
		}
		self.is_retry = false;
		let output = match (self.phase, reply) {
			(_, Reply::Redirect) => return Err(Error::Status(302)),
			// Cameras refuse OPTIONS yet count it as activity.
			(Phase::Keepalive, _) => {
				self.phase = Phase::Streaming;
				self.keepalives += 1;
				None
			}
			(Phase::Teardown, Reply::Expired | Reply::Success | Reply::Spliced) => {
				self.phase = Phase::Closed;
				return Ok(Some(Seen::Closed));
			}
			(_, Reply::Refused) => return Err(Error::Status(403)),
			(_, Reply::Expired) => return Err(Error::Status(454)),
			(Phase::Describe, _) => {
				self.phase = Phase::Setup;
				Some(Seen::Described)
			}
			(Phase::Setup, _) => {
				self.phase = Phase::Play;
				self.is_negotiated = true;
				Some(Seen::Setup)
			}
			(Phase::Play, _) => {
				self.phase = Phase::Streaming;
				Some(Seen::Playing)
			}
			(phase, _) => unreachable!("{phase:?} awaits no reply"),
		};
		if self.is_stopping {
			self.phase = Phase::Teardown;
		} else if self.phase == Phase::Streaming {
			// From when it was sent, since the server's own timer started no later than that.
			self.deadline = Some((sent + KEEPALIVE).max(self.last));
		}
		Ok(output)
	}

	fn frame(&self, channel: u8) -> Option<Seen> {
		match channel {
			_ if !self.is_negotiated || self.phase == Phase::Closed => None,
			0 => Some(Seen::Rtp),
			1 => Some(Seen::Rtcp),
			_ => None,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Auth {
	None,
	Basic,
	Digest,
}

struct Model {
	auth: Auth,
	/// Exchanges completed before the history starts.
	exchanges: u32,
	/// The most bytes each `receive` is given.
	width: usize,
}

struct Observation {
	reference: Reference,
	/// The last event, so that the clock and frames do not repeat to no effect.
	last: Option<Event>,
}

/// The bytes of `reply` to `reference`'s request, under the nonces issued so far.
fn encode(model: &Model, reference: &Reference, reply: Reply) -> Vec<u8> {
	let sequence = reference.sequence + u32::from(reply == Reply::Misnumbered);
	let status = match reply {
		Reply::Success | Reply::Spliced | Reply::Misnumbered => "200 OK",
		Reply::Continue => "100 Continue",
		Reply::Redirect => "302 Moved",
		Reply::Refused => "403 Forbidden",
		Reply::Expired => "454 Session Not Found",
		Reply::Challenge { .. } | Reply::Rejected => "401 Unauthorized",
	};
	let mut text = format!("RTSP/1.0 {status}\r\nCSeq: {sequence}\r\n");
	let mut body = "";
	match reply {
		Reply::Success | Reply::Spliced => match reference.phase {
			Phase::Describe => body = SDP,
			Phase::Setup => {
				text += "Session: sid;timeout=60\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n";
			}
			_ => text += "Session: sid\r\n",
		},
		Reply::Challenge { .. } | Reply::Rejected if model.auth == Auth::Basic => {
			text += "WWW-Authenticate: Basic realm=\"r\"\r\n";
		}
		Reply::Challenge { .. } | Reply::Rejected => {
			let stale = matches!(reply, Reply::Challenge { stale: true });
			let nonce = reference.nonces;
			text +=
				&format!("WWW-Authenticate: Digest realm=\"r\", nonce=\"n{nonce}\", qop=\"auth\", stale={stale}\r\n");
		}
		_ => {}
	}
	text += &format!("Content-Length: {}\r\n\r\n{body}", body.len());
	let mut bytes = text.into_bytes();
	if reply == Reply::Spliced {
		bytes.splice(20..20, *b"$\0\0\x03abc");
	}
	bytes
}

/// Feed `bytes` until they run out or one is refused.
fn deliver(session: &mut Session, now: Instant, bytes: &[u8], width: usize) -> (Vec<Seen>, Option<Error>) {
	let mut outputs = Vec::new();
	for chunk in bytes.chunks(width) {
		let mut input = chunk;
		while !input.is_empty() {
			let before = input.len();
			match session.receive(now, &mut input) {
				Ok(output) => outputs.extend(output.map(seen)),
				Err(error) => return (outputs, Some(error)),
			}
			assert!(input.len() < before, "a call that consumes nothing");
		}
	}
	(outputs, None)
}

impl Model {
	fn apply(
		&self,
		event: Event,
		session: &mut Session,
		it: &mut Reference,
		cx: &mut ReplayCx,
	) -> Result<(), Disabled> {
		let clock = Instant::from_elapsed(Duration::from_millis(it.now));
		let (expected, bytes) = match event {
			Event::Transmit => {
				if !it.is_due() {
					return Err(Disabled);
				}
				self.transmit(session, it, clock, cx);
				return Ok(());
			}
			Event::Forward => {
				it.now = it.last.max(it.now) + STEP;
				return Ok(());
			}
			Event::Backward => {
				it.clamped |= it.last > 0;
				it.now = 0;
				return Ok(());
			}
			Event::Teardown => {
				let result = session.teardown();
				if it.is_negotiated {
					cx.require(result == Ok(()), "a negotiated session tears down");
				} else {
					cx.require(result == Err(Error::State), "nothing to tear down");
				}
				if it.is_negotiated && !matches!(it.phase, Phase::Teardown | Phase::Closed) {
					it.is_stopping = true;
					it.deadline = None;
					if it.sent.is_none() {
						it.phase = Phase::Teardown;
					}
				}
				return Ok(());
			}
			Event::Cut { frame } => {
				it.is_cut = true;
				let bytes = match frame {
					true => b"$\0\0\x03ab".to_vec(),
					false => encode(self, it, Reply::Success)[..30].to_vec(),
				};
				(Vec::new(), bytes)
			}
			Event::Frame(channel) => {
				let expected = it.frame(channel).into_iter().collect();
				(expected, [&[b'$', channel, 0, 3][..], b"abc"].concat())
			}
			Event::Reply(reply) => {
				it.nonces += u32::from(matches!(reply, Reply::Challenge { .. }));
				let bytes = encode(self, it, reply);
				let mut expected = Vec::new();
				if reply == Reply::Spliced {
					expected.extend(it.frame(0));
				}
				it.last = it.last.max(it.now);
				match it.reply(self, reply) {
					Ok(output) => expected.extend(output),
					Err(error) => it.error = Some(error),
				}
				(expected, bytes)
			}
		};
		it.last = it.last.max(it.now);
		let (outputs, error) = deliver(session, clock, &bytes, self.width);
		cx.require(outputs == expected, "the events match the reference");
		cx.require(error == it.error, "the error matches the reference");
		Ok(())
	}

	fn transmit(&self, session: &mut Session, it: &mut Reference, clock: Instant, cx: &mut ReplayCx) {
		let method = it.method();
		it.last = it.last.max(it.now);
		it.sequence += 1;
		it.sent = Some(it.last);
		it.uses += u32::from(it.nonce.is_some());
		if it.phase == Phase::Streaming {
			it.phase = Phase::Keepalive;
			it.deadline = None;
		}
		let request = session.transmit(clock).unwrap().expect("a request is due");
		let request = std::str::from_utf8(&request).unwrap();
		cx.require(request.starts_with(method), "the method and target match the phase");
		let sequence = format!("\r\nCSeq: {}\r\n", it.sequence);
		cx.require(request.contains(&sequence), "requests count up by one");
		cx.require(
			request.contains("\r\nSession: sid\r\n") == it.is_negotiated,
			"the session is named once known",
		);
		let authorization = request
			.split("\r\n")
			.find_map(|line| line.strip_prefix("Authorization: "));
		let is_authorized = match (it.nonce, authorization) {
			(None, None) => true,
			(Some(_), Some(value)) if self.auth == Auth::Basic => value == "Basic dXNlcjpwYXNz",
			(Some(nonce), Some(value)) => {
				value.starts_with("Digest ")
					&& value.contains(&format!("nonce=\"n{nonce}\""))
					&& value.contains(&format!("nc={:08x}", it.uses))
			}
			_ => false,
		};
		cx.require(is_authorized, "the last challenge is answered with a fresh count");
	}

	/// What holds after every event.
	fn settle(session: &mut Session, it: &mut Reference, cx: &mut ReplayCx) {
		let clock = Instant::from_elapsed(Duration::from_millis(it.now));
		if it.error.is_some() {
			cx.require(session.transmit(clock) == Err(Error::State), "poisoned transmit");
			let receive = session.receive(clock, &mut &b"$\0\0\x01x"[..]);
			cx.require(receive == Err(Error::State), "poisoned receive");
			cx.require(session.teardown() == Err(Error::State), "poisoned teardown");
			cx.require(session.deadline().is_none(), "poisoned deadline");
			return;
		}
		let deadline = it.deadline.map(|at| Duration::from_millis(at.max(it.last)));
		cx.require(
			session.deadline().map(Instant::as_elapsed) == deadline,
			"the deadline matches the reference",
		);
		if !it.is_due() && !it.is_cut {
			cx.require(session.transmit(clock) == Ok(None), "one request at a time");
			it.last = it.last.max(it.now);
		}
		let waits = it.sent.is_some() || it.is_due() || it.deadline.is_some();
		cx.require(waits || it.phase == Phase::Closed, "a live session waits for something");
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Observation;

	fn events(&self, _: &[Event], seen: &Observation, out: &mut Vec<Event>) {
		let it = &seen.reference;
		if it.is_over() {
			return;
		}
		if it.is_due() {
			out.push(Event::Transmit);
		}
		if it.sent.is_some() {
			out.extend(
				[
					Reply::Success,
					Reply::Continue,
					Reply::Redirect,
					Reply::Refused,
					Reply::Expired,
				]
				.map(Event::Reply),
			);
			out.extend([Reply::Misnumbered, Reply::Challenge { stale: false }].map(Event::Reply));
			if self.auth != Auth::None {
				out.extend([Reply::Challenge { stale: true }, Reply::Rejected].map(Event::Reply));
			}
			if it.is_negotiated {
				out.push(Event::Reply(Reply::Spliced));
			}
			out.push(Event::Cut { frame: false });
		} else {
			// An answer to nothing.
			out.push(Event::Reply(Reply::Success));
		}
		if !matches!(seen.last, Some(Event::Frame(_))) {
			out.extend([0, 1, 9].map(Event::Frame));
			out.push(Event::Cut { frame: true });
		}
		if seen.last != Some(Event::Forward) {
			out.push(Event::Forward);
		}
		if it.now > 0 {
			out.push(Event::Backward);
		}
		if !it.is_stopping {
			out.push(Event::Teardown);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Observation, Disabled> {
		let credentials = (self.auth != Auth::None).then(|| Credentials::new("user", "pass", "cnonce").unwrap());
		let mut session = Session::new(URL, credentials).unwrap();
		let mut it = Reference {
			phase: Phase::Describe,
			is_negotiated: false,
			sent: None,
			sequence: 0,
			deadline: None,
			now: 0,
			last: 0,
			is_stopping: false,
			nonce: None,
			uses: 0,
			nonces: 0,
			is_retry: false,
			error: None,
			is_cut: false,
			keepalives: 0,
			retries: 0,
			clamped: false,
		};
		let prefix = (0..self.exchanges).flat_map(|_| [Event::Transmit, Event::Reply(Reply::Success)]);
		for event in prefix.chain(history.iter().copied()) {
			if it.is_over() {
				return Err(Disabled);
			}
			self.apply(event, &mut session, &mut it, cx)?;
			Self::settle(&mut session, &mut it, cx);
		}
		// The connection may end after any of them.
		let finished = match it.error {
			Some(_) => Err(Error::State),
			None if it.sent.is_some() || (it.is_cut && it.phase != Phase::Closed) => Err(Error::Header),
			None => Ok(()),
		};
		cx.require(session.finish() == finished, "EOF is clean only between messages");
		Ok(Observation {
			reference: it,
			last: history.last().copied(),
		})
	}

	fn quiet(&self, seen: &Observation) -> Result<(), &'static str> {
		match seen.reference.is_over() {
			true => Ok(()),
			false => Err("Stuck"),
		}
	}
}

type Goal = (&'static str, fn(&Reference) -> bool);

const STREAMING: Goal = ("streaming", |it| it.phase == Phase::Streaming);
const CLOSED: Goal = ("closed", |it| it.phase == Phase::Closed);
const KEPT_ALIVE: Goal = ("kept alive", |it| it.keepalives == 1 && it.error.is_none());
const CLAMPED: Goal = ("clamped", |it| it.clamped && it.keepalives == 1);
const RETRIED: Goal = ("stale nonce retried", |it| it.retries == 1 && it.error.is_none());

fn check(auth: Auth, exchanges: u32, width: usize, depth: usize, goals: &[Goal]) {
	let mut search = klaw::history(Model { auth, exchanges, width })
		.up_to(depth)
		.cover_quiet("poisoned", |_, seen| seen.reference.error.is_some());
	for &(name, goal) in goals {
		search = search.cover(name, move |_, seen| goal(&seen.reference));
	}
	let started = std::time::Instant::now();
	let stats = search.check().unwrap().stats;
	println!(
		"{auth:?} after {exchanges} exchanges by {width}: {stats:?} in {:?}",
		started.elapsed()
	);
}

#[test]
fn handshake() {
	check(Auth::None, 0, usize::MAX, 7, &[STREAMING]);
}

/// Every message arrives a byte at a time.
#[test]
fn handshake_by_the_byte() {
	check(Auth::None, 0, 1, 6, &[]);
}

#[test]
fn digest_handshake() {
	check(Auth::Digest, 0, usize::MAX, 7, &[RETRIED]);
}

#[test]
fn basic_handshake() {
	check(Auth::Basic, 0, usize::MAX, 6, &[]);
}

#[test]
fn streaming() {
	check(Auth::None, 3, usize::MAX, 7, &[CLOSED, KEPT_ALIVE, CLAMPED]);
}

/// Seven bytes at a time, on credentials the server may rotate.
#[test]
fn digest_streaming() {
	check(Auth::Digest, 3, 7, 7, &[CLOSED, KEPT_ALIVE, RETRIED]);
}
