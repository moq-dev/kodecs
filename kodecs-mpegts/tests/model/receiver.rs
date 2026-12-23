//! A receiver's buffers as ISO 13818-1 2.4.2 defines them (the T-STD), fed the bytes on the wire.
//!
//! Every byte is timed by its position, in seconds. A buffer fails the model when it holds more
//! than its size, by up to [`SLACK`] for the scheduler's whole nanoseconds.

use kodecs_mpegts::packet::TsPacket;

use crate::wire::{payload, starts};

/// Bytes of rounding allowed: a few nanoseconds at any rate the models use.
const SLACK: f64 = 1.0;
/// Bits in a packet.
const BITS: f64 = 1504.0;

/// A packet on the wire, from its first bit to its last.
#[derive(Clone, Copy)]
pub struct Sent {
	pub start: f64,
	pub end: f64,
	pub packet: TsPacket,
}

/// When a packet's bytes leave a buffer, from its first to its last.
type Passes = (f64, f64);

/// Pass `sent` through a transport buffer of `size` bytes emptying at `rx` b/s.
pub fn transport(name: &str, sent: &[Sent], rx: u64, size: usize) -> Vec<Passes> {
	let mut left = f64::MIN;
	let mut filling = f64::MIN;
	sent.iter()
		.map(|sent| {
			if left <= sent.start {
				filling = sent.start;
			}
			let from = left.max(sent.start);
			left = sent.end.max(from + BITS / rx as f64);
			let held = (left - sent.end) * rx as f64 / 8.0;
			assert!(
				held <= size as f64 + SLACK,
				"{name}: transport buffer holds {held:.1} of {size} bytes at {:.6}",
				sent.end
			);
			// 2.4.2.3: it empties at least once a second.
			assert!(
				left - filling <= 1.0 + 1e-6,
				"{name}: transport buffer busy since {filling:.6}"
			);
			(from, left)
		})
		.collect()
}

/// Pass system packets on into Bsys, 1,536 bytes emptying at Rsys, a function of the multiplex
/// rate in force (`rates`, each from a time on).
pub fn system(sent: &[Sent], passes: &[Passes], rates: &[(f64, u64)]) {
	// The bits a busy Bsys passes on between two times, each rate counting for as long as it held.
	let drained = |from: f64, to: f64| -> f64 {
		let ends = rates.iter().skip(1).map(|&(from, _)| from).chain([f64::MAX]);
		let spans = rates.iter().enumerate().zip(ends);
		spans
			.map(|((at, &(begins, rate)), ends)| {
				let begins = if at == 0 { f64::MIN } else { begins };
				(to.min(ends) - from.max(begins)).max(0.0) * (rate as f64 / 500.0).max(80_000.0)
			})
			.sum()
	};
	let (mut held, mut last) = (0.0f64, f64::MIN);
	// Step through each packet's bytes, as Bsys may empty part-way.
	const STEPS: usize = 188;
	for (sent, &(from, to)) in sent.iter().zip(passes) {
		for step in 1..=STEPS {
			let at = from + (to - from) * step as f64 / STEPS as f64;
			if last > f64::MIN {
				held = (held - drained(last, at) / 8.0).max(0.0);
			}
			held += 188.0 / STEPS as f64;
			last = at;
		}
		assert!(
			held <= 1_536.0 + 2.0 * SLACK,
			"Bsys holds {held:.1} bytes at {:.6}",
			sent.end
		);
	}
}

/// Pass video through MB, which feeds EB at `leak` b/s and discards PES headers.
pub fn multiplexing(name: &str, sent: &[Sent], passes: &[Passes], leak: u64) -> Vec<Passes> {
	let rbx = leak as f64;
	// 2.14.3.1: BSmux and BSoh, 4 ms and 1/750 s of the larger of Rbx and 2 Mb/s.
	let size = (0.004 + 1.0 / 750.0) * rbx.max(2_000_000.0) / 8.0;
	let mut left = f64::MIN;
	sent.iter()
		.zip(passes)
		.map(|(sent, &(from, to))| {
			let body = payload(&sent.packet);
			let header = if starts(&sent.packet) {
				9 + usize::from(body[8])
			} else {
				0
			};
			let from = left.max(from);
			left = to.max(from + (body.len() - header) as f64 * 8.0 / rbx);
			let held = (left - to) * rbx / 8.0 + header as f64;
			assert!(
				held <= size + SLACK,
				"{name}: MB holds {held:.1} of {size:.1} bytes at {to:.6}"
			);
			(from, left)
		})
		.collect()
}

/// Bytes that leave a decoder buffer together.
#[derive(Clone, Copy, Debug)]
pub struct Removal {
	/// Payload bytes on the PID through these.
	pub through: usize,
	pub decode: f64,
	/// Whether they must all have arrived by then.
	pub due: bool,
}

/// Fill a decoder buffer of `size` bytes, which each of `removals` empties at its decode time.
pub fn decoder(name: &str, sent: &[Sent], passes: &[Passes], removals: &[Removal], size: usize) {
	// The payload received through the end of each packet.
	let mut received = 0;
	let received: Vec<usize> = sent
		.iter()
		.map(|sent| {
			received += payload(&sent.packet).len();
			received
		})
		.collect();
	let entered = |at: f64| {
		let done = passes.partition_point(|&(_, to)| to <= at);
		let whole = done.checked_sub(1).map_or(0, |last| received[last]);
		let part = passes
			.get(done)
			.filter(|&&(from, _)| from < at)
			.map_or(0.0, |&(from, to)| {
				(received[done] - whole) as f64 * (at - from) / (to - from)
			});
		whole as f64 + part
	};
	let mut gone = 0;
	for &Removal { through, decode, due } in removals {
		let entered = entered(decode);
		// It holds the most just before a removal.
		let held = entered - gone as f64;
		assert!(
			held <= size as f64 + SLACK,
			"{name}: decoder buffer holds {held:.1} of {size} bytes at {decode:.6}"
		);
		assert!(
			!due || entered + SLACK >= through as f64,
			"{name}: {:.1} bytes short at decode time {decode:.6}",
			through as f64 - entered
		);
		gone = through;
	}
}
