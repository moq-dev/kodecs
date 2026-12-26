use super::{Driver, FRAME, NOW, Outcome, flush, settle};
use crate::server::{Connect, Message, PlayOptions, Request, Step};
use crate::time::RtmpTimestamp;
use crate::{Error, PublishMode, Server};

/// How the driver answers a request.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Answer {
	Accept,
	Reject,
	/// Accept, then send a frame and finish a playback.
	Finish,
	/// Read as far as the request allows, then accept.
	Wait,
}

/// What the driver was handed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seen {
	Publish(Connect, String, PublishMode),
	Play(Connect, String, PlayOptions),
	Message(Message),
	/// The driver rejected the request.
	Rejected,
	/// The driver finished the playback.
	Finished,
	/// A viewer stopped, or a client withdrew its request.
	Closed,
	Error(String),
}

/// Drives `server` over a client's `reads`.
pub(crate) fn drive<'a>(server: Server, reads: impl Iterator<Item = &'a [u8]>, answer: Answer) -> Outcome<Seen> {
	let mut driver = Driver::new(reads);
	run(&mut driver, server, answer);
	driver.outcome()
}

fn error(error: Error) -> Seen {
	Seen::Error(error.to_string())
}

fn run<'a>(driver: &mut Driver<Seen, impl Iterator<Item = &'a [u8]>>, mut server: Server, answer: Answer) {
	let mut request = loop {
		server = match server.poll_request(NOW) {
			Step::Pending(server) => server,
			Step::Request(request) => break request,
			Step::Failed { mut io, error: failure } => return driver.finish(&mut io, error(failure)),
		};
		if !driver.exchange(server.io()) {
			return;
		}
	};
	let (mut connect, key) = (request.connect().clone(), request.stream_key().to_owned());
	settle(&mut connect.object_encoding);
	driver.seen.push(match &request {
		Request::Publish(publish) => Seen::Publish(connect, key, publish.mode()),
		Request::Play(play) => Seen::Play(connect, key, play.options().clone()),
	});

	if answer == Answer::Wait {
		request = match wait(driver, request) {
			Some(request) => request,
			None => return,
		};
	}

	match request {
		Request::Publish(publish) if answer == Answer::Reject => {
			let mut io = match publish.reject("NetStream.Publish.Denied", "no", NOW) {
				Ok(io) => io,
				Err(failure) => return driver.stop(error(failure)),
			};
			driver.finish(&mut io, Seen::Rejected);
		}
		Request::Play(play) if answer == Answer::Reject => {
			let mut io = match play.reject("NetStream.Play.Failed", "no", NOW) {
				Ok(io) => io,
				Err(failure) => return driver.stop(error(failure)),
			};
			driver.finish(&mut io, Seen::Rejected);
		}
		Request::Publish(publish) => {
			let mut publisher = match publish.accept(NOW) {
				Ok(publisher) => publisher,
				Err(failure) => return driver.stop(error(failure)),
			};
			loop {
				match publisher.poll_message(NOW) {
					Ok(Some(Message::End)) => return driver.finish(publisher.io(), Seen::Message(Message::End)),
					Ok(Some(message)) => driver.seen.push(Seen::Message(message)),
					Ok(None) if driver.exchange(publisher.io()) => {}
					Ok(None) => return,
					Err(failure) => return driver.finish(publisher.io(), error(failure)),
				}
			}
		}
		Request::Play(play) => {
			let mut player = match play.accept(NOW) {
				Ok(player) => player,
				Err(failure) => return driver.stop(error(failure)),
			};
			if answer == Answer::Finish {
				player.send_video(FRAME, RtmpTimestamp::new(5)).unwrap();
				player.send_audio(FRAME, RtmpTimestamp::new(6)).unwrap();
				let mut io = match player.finish(NOW) {
					Ok(io) => io,
					Err(failure) => return driver.stop(error(failure)),
				};
				return driver.finish(&mut io, Seen::Finished);
			}
			loop {
				match player.poll_closed(NOW) {
					Ok(true) => return driver.finish(player.io(), Seen::Closed),
					Ok(false) if driver.exchange(player.io()) => {}
					Ok(false) => return,
					Err(failure) => return driver.finish(player.io(), error(failure)),
				}
			}
		}
	}
}

/// Reads as far as `request` allows. `None` once the connection is over.
fn wait<'a>(driver: &mut Driver<Seen, impl Iterator<Item = &'a [u8]>>, mut request: Request) -> Option<Request> {
	loop {
		let closed = match &mut request {
			Request::Publish(publish) => publish.poll_closed(NOW),
			Request::Play(play) => play.poll_closed(NOW),
		};
		match closed {
			Ok(false) => {}
			Ok(true) => {
				driver.finish(request.io(), Seen::Closed);
				let accepted = match request {
					Request::Publish(publish) => publish.accept(NOW).err(),
					Request::Play(play) => play.accept(NOW).err(),
				};
				assert!(matches!(accepted, Some(Error::Closed)));
				return None;
			}
			Err(failure) => {
				driver.finish(request.io(), error(failure));
				return None;
			}
		}
		driver.sent.extend(flush(request.io()));
		// Media the publisher will return first holds back reading.
		if !request.io().wants_read() || !driver.exchange(request.io()) {
			return Some(request);
		}
	}
}
