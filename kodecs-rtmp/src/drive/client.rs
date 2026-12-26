use super::{Driver, FRAME, NOW, Outcome};
use crate::client::{Connected, Message, Player, Publisher, Refusal, Role, Step};
use crate::time::RtmpTimestamp;
use crate::{Client, Error, Io};

/// What the driver was handed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seen {
	Ready(Connected),
	Refused(Refusal),
	Message(Message),
	/// The driver finished its publish.
	Finished,
	Error(String),
}

/// Why a role did not finish. A publisher can fail while queuing its final protocol reply, while
/// a player simply continues driving after the finish mode is selected.
pub(crate) enum FinishError<R> {
	Continue(R),
	Failed(Error),
}

/// A role under test, polled alike.
pub(crate) trait Driven: Role + Sized {
	fn io(&mut self) -> &mut Io;
	fn connected(&self) -> &Connected;
	fn poll(&mut self) -> Result<Option<Message>, Error>;
	/// Sends a frame and finishes, which only a publisher can.
	fn finish(self) -> Result<Io, FinishError<Self>>;
}

impl Driven for Publisher {
	fn io(&mut self) -> &mut Io {
		self.io()
	}

	fn connected(&self) -> &Connected {
		self.connected()
	}

	fn poll(&mut self) -> Result<Option<Message>, Error> {
		Ok(self.poll_status(NOW)?.map(Message::Status))
	}

	fn finish(mut self) -> Result<Io, FinishError<Self>> {
		if let Err(failure) = self.send_video(FRAME, RtmpTimestamp::new(5)) {
			return Err(FinishError::Failed(failure));
		}
		match self.finish(NOW) {
			Ok(io) => Ok(io),
			Err(failure) => Err(FinishError::Failed(failure)),
		}
	}
}

impl Driven for Player {
	fn io(&mut self) -> &mut Io {
		self.io()
	}

	fn connected(&self) -> &Connected {
		self.connected()
	}

	fn poll(&mut self) -> Result<Option<Message>, Error> {
		self.poll_message(NOW)
	}

	fn finish(self) -> Result<Io, FinishError<Self>> {
		Err(FinishError::Continue(self))
	}
}

/// Drives `client` over a server's `reads`, finishing a publish once accepted if `finish`.
pub(crate) fn drive<'a, R: Driven>(
	client: Client<R>,
	reads: impl Iterator<Item = &'a [u8]>,
	finish: bool,
) -> Outcome<Seen> {
	let mut driver = Driver::new(reads);
	run(&mut driver, client, finish);
	driver.outcome()
}

fn run<'a, R: Driven>(driver: &mut Driver<Seen, impl Iterator<Item = &'a [u8]>>, mut client: Client<R>, finish: bool) {
	let error = |error: Error| Seen::Error(error.to_string());
	let mut role = loop {
		client = match client.poll_ready(NOW) {
			Step::Pending(client) => client,
			Step::Ready(role) => break role,
			Step::Refused { mut io, refusal } => return driver.finish(&mut io, Seen::Refused(refusal)),
			Step::Failed { mut io, error: failure } => return driver.finish(&mut io, error(failure)),
		};
		if !driver.exchange(client.io()) {
			return;
		}
	};
	driver.seen.push(Seen::Ready(role.connected().clone()));
	if finish {
		role = match role.finish() {
			Ok(mut io) => return driver.finish(&mut io, Seen::Finished),
			Err(FinishError::Continue(role)) => role,
			Err(FinishError::Failed(failure)) => return driver.stop(error(failure)),
		};
	}
	loop {
		match role.poll() {
			Ok(Some(Message::End)) => return driver.finish(role.io(), Seen::Message(Message::End)),
			Ok(Some(message)) => driver.seen.push(Seen::Message(message)),
			Ok(None) if driver.exchange(role.io()) => {}
			Ok(None) => return,
			Err(failure) => return driver.finish(role.io(), error(failure)),
		}
	}
}
