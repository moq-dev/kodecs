//! The generated Rust against what Rattle's interpreter answered for the same scripts.

/// Replays one script of `mir/cases.txt` through the generated function `name`, or returns `None`
/// for an unknown one.
pub fn replay_mir_case(name: &str, script: &[u8]) -> Option<u64> {
	Some(match name {
		"engine_cases" => crate::api::engine_cases(script),
		"encode_cases" => crate::api::encode_cases(script),
		"kernel_cases" => crate::api::kernel_cases(script),
		"motion_cases" => crate::api::motion_cases(script),
		"pixel_cases" => crate::api::pixel_cases(script),
		"stream_cases" => crate::api::stream_cases(script),
		"cavlc_cases" => crate::api::cavlc_cases(script),
		"write_cases" => crate::api::write_cases(script),
		"transform_cases" => crate::api::transform_cases(script),
		"decode_cases" => crate::api::decode_cases(script),
		"policy_cases" => crate::api::policy_cases(script),
		"slice_cases" => crate::api::slice_cases(script),
		_ => return None,
	})
}

#[cfg(test)]
fn check(line: &str) {
	// An empty script leaves its field empty.
	let mut fields = line.split(' ');
	let name = fields.next().unwrap();
	let hex = fields.next().unwrap();
	let want: u64 = fields.next().unwrap().parse().unwrap();
	let script: Vec<u8> = (0..hex.len())
		.step_by(2)
		.map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
		.collect();
	let got = replay_mir_case(name, &script).unwrap_or_else(|| panic!("unknown function in {line}"));
	assert_eq!(got, want, "{line}");
}

#[cfg(test)]
#[test]
fn generated_matches_interpreter() {
	for line in include_str!("../../mir/cases.txt").lines() {
		check(line);
	}
}

/// The first script of each function with 40 bytes, or its longest, few enough for Miri.
#[cfg(test)]
#[test]
fn one_script_of_each_function_matches() {
	let mut picked = std::collections::BTreeMap::new();
	for line in include_str!("../../mir/cases.txt").lines() {
		let mut fields = line.split(' ');
		let name = fields.next().unwrap();
		let size = fields.next().unwrap().len();
		let (longest, script) = picked.entry(name).or_insert((size, line));
		if *longest < 80 && size > *longest {
			(*longest, *script) = (size, line);
		}
	}
	for (_, line) in picked.into_values() {
		check(line);
	}
}
