//! Replay every generated MIR case, and two whole calls, on native Rust and bare WebAssembly.
#![forbid(unsafe_code)]

use kodecs_aec::{AudioProcessor, BandSplitter, Channels, Config, FrameRate, Stream, replay_mir_case};

/// The same calls that `kodecs-aec` tests in each of its native dispatch modes.
#[path = "../../kodecs-aec/src/test/calls.rs"]
mod calls;

fn replay() {
	for line in include_str!("../../kodecs-aec/mir/cases.txt").lines() {
		let mut words = line.split_whitespace();
		let name = words.next().expect("case name");
		let hex = words.next().expect("case bytes");
		let input: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("case hex"))
			.collect();
		let expected: u64 = words.next().expect("case hash").parse().expect("case hash number");
		let actual = replay_mir_case(name, &input).unwrap_or_else(|| panic!("unknown case {name}"));
		assert_eq!(actual, expected, "{line}");
	}
}

fn main() {
	replay();
	calls::check();
}

#[test]
fn mir_cases() {
	replay();
}

#[test]
fn whole_calls() {
	calls::check();
}
