//! Timed by the native swole runner. Keep a whole batch in the module.
#![forbid(unsafe_code)]
mod encode;
#[path = "../src/fixtures.rs"]
mod fixtures;
mod lc;
mod work;

fn main() {
	let stage = env!("AAC_STAGE");
	let iterations = work::iterations(stage);
	match stage {
		"lc" | "planar" => {
			let mut input = lc::setup(stage == "planar");
			for _ in 0..iterations {
				assert!(lc::run(&mut input).is_finite());
			}
		}
		"enc1" | "enc2" | "enc6" => {
			let mut input = encode::setup(stage[3..].parse().unwrap());
			for _ in 0..iterations {
				assert_ne!(encode::run(&mut input), 0);
			}
		}
		_ => {
			let mode = match stage {
				"v1" => 0,
				"v20" | "ps20" => 20,
				"v2" | "ps" | "sbr" => 34,
				_ => unreachable!(),
			};
			let mut work = work::Work::new(mode);
			for _ in 0..iterations {
				match stage {
					"sbr" => work.sbr(),
					"ps" | "ps20" => work.ps(),
					_ => assert!(work.decode().is_finite()),
				}
			}
		}
	}
}
