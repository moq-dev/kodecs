//! Git builds translate the workspace's verified MIR. Archives contain Rust.
#![forbid(unsafe_code)]

use std::{env, fs, path::Path, process::Command};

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
	println!("cargo::rustc-check-cfg=cfg(mir2rs_test_sets)");
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("generated");
	println!("cargo::rerun-if-changed=snek.toml");
	println!("cargo::rerun-if-changed=mir");
	// Cargo creates Cargo.toml.orig in an archive. Never use leftover
	// materialized files in a checkout.
	if Path::new("Cargo.toml.orig").is_file() {
		println!("cargo::rerun-if-changed=src/generated");
		let root = fs::read_to_string("src/generated/lib.rs").expect("missing materialized Rust");
		let hashes = fs::read_to_string("mir/rpkg.sha256").unwrap();
		let mir = hashes
			.lines()
			.find_map(|line| line.strip_suffix("  rpkg.json"))
			.expect("missing MIR hash");
		assert!(
			root.lines()
				.any(|line| line.strip_prefix("// snek-rpkg-sha256: ") == Some(mir)),
			"wrong MIR in package"
		);
		assert_eq!(
			fs::read("snek.toml").unwrap(),
			fs::read("src/generated/snek.toml").unwrap(),
			"stale exports in package"
		);
		fs::create_dir_all(&out).unwrap();
		for file in ["lib.rs", "api.rs", "mir.rs", "rt.rs", "simd.rs"] {
			fs::copy(Path::new("src/generated").join(file), out.join(file)).unwrap();
		}
	} else {
		for path in ["../snek.toml", "../just/rattle.py", "proofs", "specs"] {
			println!("cargo::rerun-if-changed={path}");
		}
		watch_rattle_sources("src");
		let mut emit = Command::new("python");
		emit.current_dir("..")
			.args(["just/rattle.py", "emit", "kodecs_opus"])
			.arg(&out);
		if matches!(env::var("OPT_LEVEL").unwrap().as_str(), "s" | "z") {
			emit.arg("--size");
		}
		assert!(
			emit.status()
				.expect("Git builds require the workspace Python and snek toolchain")
				.success(),
			"Rattle translation failed. Run just rattle-prove after editing the core"
		);
	}
	// mir2rs uses crate-relative paths for its four modules. Include the
	// declarations at the root, keeping its API private to this crate.
	let root = fs::read_to_string(out.join("lib.rs")).unwrap();
	let private = root
		.trim_end()
		.strip_suffix("pub use api::*;")
		.expect("unexpected mir2rs exports");
	fs::write(out.join("private.rs"), private).unwrap();
}
