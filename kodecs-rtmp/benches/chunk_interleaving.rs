//! Decode one hot CSID while other CSIDs retain incomplete messages.
//! Sweep the table size independently of message size and chunk count.
//!
//! Run with `cargo bench -p kodecs-rtmp --bench chunk_interleaving`.

mod pair;

use std::fmt;
use std::time::Duration;

use kodecs_rtmp::client::{Client, Config};
use kodecs_rtmp::server::{Message, Publisher, Request};
use swole::bench;

/// A video message in chunks of `chunk` bytes, the first under a full header.
fn message(csid: u16, length: usize, chunk: usize) -> Vec<u8> {
	let basic = if csid < 64 {
		vec![csid as u8]
	} else {
		vec![0, (csid - 64) as u8]
	};
	let mut bytes = basic.clone();
	bytes.extend_from_slice(&[0, 0, 1]);
	bytes.extend_from_slice(&(length as u32).to_be_bytes()[1..]);
	bytes.extend_from_slice(&[9, 1, 0, 0, 0]);
	bytes.extend(std::iter::repeat_n(42, length.min(chunk)));
	for start in (chunk..length).step_by(chunk) {
		let mut continuation = basic.clone();
		continuation[0] |= 0xc0;
		bytes.extend_from_slice(&continuation);
		bytes.extend(std::iter::repeat_n(42, chunk.min(length - start)));
	}
	bytes
}

/// Retained CSIDs, chunk size, and hot message length, named `ids_<n>/chunk_<n>/<length>`.
#[derive(Clone, Copy)]
struct Chunks {
	ids: u16,
	chunk: usize,
	length: usize,
}

impl fmt::Display for Chunks {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "ids_{}/chunk_{}/{}", self.ids, self.chunk, self.length)
	}
}

fn chunks() -> Vec<Chunks> {
	let mut cases = Vec::new();
	for ids in [1, 16, 64, 256] {
		for length in [128, 4096, 65536] {
			for chunk in [128, 4096] {
				cases.push(Chunks { ids, chunk, length });
			}
		}
	}
	cases
}

/// A server holding `ids - 1` incomplete messages, and the hot message to decode.
struct Interleaved {
	publisher: Publisher,
	bytes: Vec<u8>,
	length: usize,
}

fn interleaved(case: Chunks) -> Interleaved {
	let client = Client::publish(Config::default(), "live", "stream", [0; 32]);
	let (_, Request::Publish(publish)) = pair::request(client) else {
		panic!("the client asked to publish");
	};
	let mut publisher = publish.accept(Duration::ZERO).unwrap();
	// Set Chunk Size, on chunk stream 2.
	let mut waiting = vec![2, 0, 0, 0, 0, 0, 4, 1, 0, 0, 0, 0];
	waiting.extend((case.chunk as u32).to_be_bytes());
	for csid in 3..(case.ids + 2) {
		let bytes = message(csid, case.chunk * 2, case.chunk);
		let header = if csid < 64 { 12 } else { 13 };
		waiting.extend(&bytes[..header + case.chunk]);
	}
	pair::sent(publisher.io());
	assert_eq!(publisher.poll_message(Duration::ZERO).unwrap(), None);
	publisher.io().read(&waiting).unwrap();
	assert_eq!(publisher.poll_message(Duration::ZERO).unwrap(), None);
	Interleaved {
		publisher,
		bytes: message(2, case.length, case.chunk),
		length: case.length,
	}
}

#[bench(args = chunks(), setup = interleaved, bytes = |case: Chunks| case.length)]
fn rtmp_chunks(input: &mut Interleaved) -> Option<Message> {
	let publisher = &mut input.publisher;
	let io = publisher.io();
	io.sent(io.outgoing().len());
	io.read(&input.bytes).unwrap();
	let message = publisher.poll_message(Duration::ZERO).unwrap();
	assert!(matches!(&message, Some(Message::Video { data, .. }) if data.len() == input.length));
	assert!(publisher.poll_message(Duration::ZERO).unwrap().is_none());
	message
}

mod rtmp_amf0 {
	use swole::bench;

	const COUNTS: [usize; 3] = [1024, 65536, 1048576];

	fn nulls_bytes(count: usize) -> Vec<u8> {
		vec![5; count]
	}

	fn properties_bytes(count: usize) -> Vec<u8> {
		let mut bytes = vec![3];
		for _ in 0..count {
			bytes.extend_from_slice(&[0, 1, b'a', 5]);
		}
		bytes.extend_from_slice(&[0, 0, 9]);
		bytes
	}

	#[bench(args = COUNTS, setup = nulls_bytes, bytes = |count| count)]
	fn nulls(bytes: &[u8]) -> usize {
		kodecs_rtmp::amf0::Values::decode(bytes).unwrap().len()
	}

	#[bench(args = COUNTS, setup = properties_bytes, bytes = |count| 4 * count + 4)]
	fn properties(bytes: &[u8]) -> usize {
		kodecs_rtmp::amf0::Values::decode(bytes).unwrap().len()
	}
}

mod rtmp_connect_fourccs {
	use std::time::Duration;

	use swole::bench;

	use crate::pair;
	use kodecs_rtmp::amf0::Amf0Value;
	use kodecs_rtmp::client::{Client, Config};
	use kodecs_rtmp::server::{Server, Step};

	const COUNTS: [usize; 3] = [16, 256, 4096];

	/// A server past the handshake and a `connect` command whose `field` holds `value`.
	fn connect(field: &str, value: Amf0Value) -> (Server, Vec<u8>) {
		let mut config = Config::default();
		config.connect_properties.insert(field.to_owned(), value);
		let client = Client::publish(config, "live", "stream", [0; 32]);
		let (_, mut server, connect) = pair::greeted(client);
		pair::sent(server.io());
		(server, connect)
	}

	fn names(count: usize) -> impl Iterator<Item = String> {
		(0..count).rev().map(|id| format!("{id:04x}"))
	}

	fn array_input(count: usize) -> (Server, Vec<u8>) {
		let value = Amf0Value::StrictArray(names(count).map(Amf0Value::Utf8String).collect());
		connect("fourCcList", value)
	}

	fn object_input(count: usize) -> (Server, Vec<u8>) {
		let value = Amf0Value::Object(
			names(count)
				.map(|name| (name.clone(), Amf0Value::Utf8String(name)))
				.collect(),
		);
		connect("fourCcList", value)
	}

	fn info_map_input(count: usize) -> (Server, Vec<u8>) {
		let value = Amf0Value::Object(names(count).map(|name| (name, Amf0Value::Number(1.0))).collect());
		connect("videoFourCcInfoMap", value)
	}

	/// Handles the command, returning everything so that no free counts.
	fn handle((mut server, connect): (Server, Vec<u8>)) -> (Step, Vec<u8>) {
		server.io().read(&connect).unwrap();
		(server.poll_request(Duration::ZERO), connect)
	}

	#[bench(args = COUNTS, setup = array_input, items = |count| count)]
	fn array(input: (Server, Vec<u8>)) -> (Step, Vec<u8>) {
		handle(input)
	}

	#[bench(args = COUNTS, setup = object_input, items = |count| count)]
	fn object(input: (Server, Vec<u8>)) -> (Step, Vec<u8>) {
		handle(input)
	}

	#[bench(args = COUNTS, setup = info_map_input, items = |count| count)]
	fn info_map(input: (Server, Vec<u8>)) -> (Step, Vec<u8>) {
		handle(input)
	}
}

fn main() {
	swole::main();
}
