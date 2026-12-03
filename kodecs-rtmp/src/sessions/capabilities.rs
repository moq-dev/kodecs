use crate::amf0::{Properties, Value};
use std::collections::{HashMap, HashSet};

pub(super) const FOURCC_CAN_DECODE: u32 = 0x01;
pub(super) const FOURCC_CAN_FORWARD: u32 = 0x04;

/// The Enhanced RTMP FourCCs a peer advertised for one media kind.
#[derive(Debug, PartialEq, Clone, Default)]
pub struct FourCcSupport {
	/// Whether the peer advertised the `*` wildcard.
	pub any: bool,
	/// The explicit FourCC allow-list.
	pub fourccs: Vec<[u8; 4]>,
}

pub(super) fn parse_caps_ex(properties: Properties<'_>) -> u32 {
	match properties.get("capsEx") {
		Some(Value::Number(number)) if number >= 0.0 => number as u32,
		_ => 0,
	}
}

pub(super) fn parse_fourcc_list(value: Value<'_>) -> FourCcSupport {
	let mut support = FourCcSupport::default();
	match value {
		Value::StrictArray(values) => {
			for value in values {
				if let Value::Utf8String(name) = value {
					add_fourcc(&mut support, name);
				}
			}
		}
		Value::Object(properties) => {
			let mut names = HashMap::new();
			for (key, value) in properties {
				add_fourcc(&mut support, key);
				// Only the final value for a key advertises a codec.
				if let Value::Utf8String(name) = value
					&& (name.len() == 4 || name == "*")
				{
					names.insert(key, name);
				} else {
					names.remove(key);
				}
			}
			for name in names.into_values() {
				add_fourcc(&mut support, name);
			}
		}
		Value::Utf8String(s) => {
			for part in s.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
				add_fourcc(&mut support, part);
			}
		}
		_ => {}
	}
	support.fourccs.sort_unstable();
	support.fourccs.dedup();
	support
}

pub(super) fn parse_fourcc_info_map(value: Value<'_>, accepted: u32) -> FourCcSupport {
	let mut support = FourCcSupport::default();
	let Value::Object(properties) = value else {
		return support;
	};
	let mut codecs = HashSet::new();
	for (name, value) in properties {
		let supported = matches!(value, Value::Number(mask) if (mask as u32) & accepted != 0);
		if name == "*" {
			support.any = supported;
		} else if let Ok(fourcc) = <[u8; 4]>::try_from(name.as_bytes()) {
			if supported {
				codecs.insert(fourcc);
			} else {
				codecs.remove(&fourcc);
			}
		}
	}
	support.fourccs = codecs.into_iter().collect();
	support.fourccs.sort_unstable();
	support
}

fn add_fourcc(support: &mut FourCcSupport, name: &str) {
	if name == "*" {
		support.any = true;
		return;
	}
	if name.len() == 4 {
		let fourcc = name.as_bytes().try_into().expect("checked length");
		support.fourccs.push(fourcc);
	}
}

pub(super) fn merge_fourcc_support(target: &mut FourCcSupport, source: FourCcSupport) {
	target.any |= source.any;
	target.fourccs.extend(source.fourccs);
	target.fourccs.sort_unstable();
	target.fourccs.dedup();
}
