#![forbid(unsafe_code)]

use std::{env, fs, path::PathBuf, process::Command};

fn watch_rattle_sources(dir: impl AsRef<std::path::Path>) {
	for entry in fs::read_dir(dir).unwrap() {
		let entry = entry.unwrap();
		let path = entry.path();
		if entry.file_type().unwrap().is_dir() {
			watch_rattle_sources(path);
		} else if path.extension().is_some_and(|ext| ext == "rt" || ext == "antt") {
			println!("cargo::rerun-if-changed={}", path.display());
		}
	}
}

fn main() {
	println!("cargo::rustc-check-cfg=cfg(mir2rs_scalar)");
	let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
	let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
	println!("cargo::rerun-if-changed=mir");
	println!("cargo::rerun-if-changed=snek.toml");
	let dir = if here.join("Cargo.toml.orig").is_file() {
		println!("cargo::rerun-if-changed=src/generated");
		here.join("src/generated")
	} else {
		for path in ["../snek.toml", "../just/rattle.py", "proofs", "specs"] {
			println!("cargo::rerun-if-changed={path}");
		}
		watch_rattle_sources("src");
		let dir = out.join("generated");
		let status = Command::new("python")
			.current_dir(here.join(".."))
			.args(["just/rattle.py", "emit", "kodecs_yuv"])
			.arg(&dir)
			.status()
			.expect("Git builds need the Nix development shell");
		assert!(status.success(), "failed to translate kodecs_yuv");
		dir
	};
	// mir2rs uses crate-relative imports. Keep all four modules private.
	let mut modules = String::new();
	for name in ["api", "mir", "rt", "simd"] {
		let mut file = dir.join(format!("{name}.rs"));
		if name == "rt" {
			// snek v0.1.1 emits a Rust 1.97 integer helper even for programs
			// that never call it. Preserve the workspace's 1.91 floor.
			let runtime = fs::read_to_string(&file).unwrap();
			file = out.join("rt.rs");
			fs::write(
				&file,
				runtime.replace("mask.isolate_lowest_one()", "mask & mask.wrapping_neg()"),
			)
			.unwrap();
		}
		// The generator ships its own allow attributes. Keep the exceptions
		// local to the generated code, including platform-dependent lints.
		modules.push_str(&format!(
			r#"#[allow(
	clippy::allow_attributes, clippy::allow_attributes_without_reason,
	dead_code, unused_macros, unused_imports, unexpected_cfgs,
	unused_unsafe, improper_ctypes_definitions,
	reason = "generated mir2rs runtime",
)]
#[path = {file:?}]
mod {name};
"#
		));
	}
	fs::write(out.join("modules.rs"), modules).unwrap();
}
