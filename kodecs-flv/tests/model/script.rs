//! Every bounded sequence of AMF0 tokens as an argument, against a stack of what is still open.

use klaw::{Disabled, History, ReplayCx};
use kodecs_flv::{Error, Script};

/// The most containers around a value.
const LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Number,
	Text,
	Null,
	Object,
	/// An ECMA array, whose count is only a hint.
	Counted,
	/// A strict array of this many values.
	Strict(u32),
	/// An empty key and the end marker.
	End,
	/// A marker AMF0 does not allow here.
	Unsupported,
}

/// What a container still expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
	Keys,
	Values(u32),
}

struct Reference {
	wire: Vec<u8>,
	open: Vec<Open>,
	deepest: usize,
	/// The one value is complete.
	is_whole: bool,
	is_invalid: bool,
}

struct Model {
	/// Containers around the first token.
	depth: usize,
	is_wrapped: bool,
}

impl Reference {
	fn push(&mut self, event: Event) {
		if event == Event::End {
			self.wire.extend([0, 0, 9]);
			self.is_invalid |= self.open.pop() != Some(Open::Keys);
			self.settle();
			return;
		}
		if self.is_whole {
			self.is_invalid = true;
		}
		match self.open.last_mut() {
			Some(Open::Keys) => self.wire.extend(b"\0\x01k"),
			Some(Open::Values(left)) => *left -= 1,
			None => {}
		}
		let opened = match event {
			Event::Number => {
				self.wire.extend([0; 9]);
				None
			}
			Event::Text => {
				self.wire.extend(b"\x02\0\x02\0\x09");
				None
			}
			Event::Null => {
				self.wire.push(5);
				None
			}
			Event::Object => {
				self.wire.push(3);
				Some(Open::Keys)
			}
			Event::Counted => {
				self.wire.extend(b"\x08\xff\xff\xff\xff");
				Some(Open::Keys)
			}
			Event::Strict(count) => {
				self.wire.push(10);
				self.wire.extend(count.to_be_bytes());
				(count > 0).then_some(Open::Values(count))
			}
			Event::Unsupported => {
				self.wire.push(13);
				self.is_invalid = true;
				None
			}
			Event::End => unreachable!(),
		};
		self.open.extend(opened);
		self.deepest = self.deepest.max(self.open.len());
		self.is_invalid |= self.open.len() > LIMIT;
		self.settle();
	}

	/// Close the strict arrays that this value filled.
	fn settle(&mut self) {
		while self.open.last() == Some(&Open::Values(0)) {
			self.open.pop();
		}
		self.is_whole = self.open.is_empty();
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		if it.is_invalid {
			return;
		}
		out.extend([Event::Number, Event::Text, Event::Null, Event::Object, Event::Counted]);
		out.extend([Event::Strict(0), Event::Strict(2), Event::Unsupported]);
		// An end marker after a key or in a strict array reads as a value instead.
		if it.open.last() == Some(&Open::Keys) {
			out.push(Event::End);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let mut it = Reference {
			wire: Vec::new(),
			open: Vec::new(),
			deepest: 0,
			is_whole: false,
			is_invalid: false,
		};
		for _ in 0..self.depth {
			it.push(Event::Object);
		}
		for &event in history {
			if it.is_invalid {
				return Err(Disabled);
			}
			it.push(event);
		}
		let prefix: &[u8] = if self.is_wrapped { b"\x02\0\x0aonMetaData" } else { b"" };
		let script = Script {
			name: if self.is_wrapped { b"@setDataFrame" } else { b"event" },
			argument: &[prefix, &it.wire].concat(),
		};
		let name = [&[2, 0, u8::try_from(script.name.len()).unwrap()], script.name].concat();
		let wire = [name.as_slice(), script.argument].concat();
		let parsed = Script::parse(&wire);
		if it.is_whole && !it.is_invalid {
			cx.require(parsed == Ok(script), "a whole value reads back");
			cx.require(script.encode() == Ok(wire), "a whole value encodes");
			return Ok(it);
		}
		let error = if it.is_invalid { Error::Script } else { Error::Short };
		cx.require(parsed == Err(error), "anything else is refused");
		cx.require(script.encode() == Err(error), "the writer agrees");
		Ok(it)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		it.is_invalid.then_some(()).ok_or("Stuck")
	}
}

fn check(depth: usize, is_wrapped: bool, tokens: usize) {
	let stats = klaw::history(Model { depth, is_wrapped })
		.up_to(tokens)
		.cover("a whole value", |_, it| it.is_whole && !it.is_invalid)
		.cover_quiet("refused", |_, it| it.is_invalid)
		.check()
		.unwrap()
		.stats;
	println!("{depth} deep, wrapped {is_wrapped}: {stats:?}");
}

#[test]
fn tokens() {
	check(0, false, 5);
}

#[test]
fn wrapped_tokens() {
	check(0, true, 4);
}

/// Starts two below the limit, and needs a token to close each container.
#[test]
fn nesting_limit() {
	let stats = klaw::history(Model {
		depth: LIMIT - 2,
		is_wrapped: false,
	})
	.up_to(4)
	.cover("at the limit", |_, it| it.deepest == LIMIT && !it.is_invalid)
	.cover_quiet("past the limit", |_, it| it.deepest > LIMIT)
	.check()
	.unwrap()
	.stats;
	println!("near the limit: {stats:?}");
}
