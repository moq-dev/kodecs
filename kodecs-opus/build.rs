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

// Full file hashes are checked by just/rattle.py before release and on the unpacked archive.
fn packaged() -> bool {
	use std::path::Path;

	println!("cargo::rerun-if-env-changed=SNEK_ALLOW_MATERIALIZED");
	for path in [
		"snek.toml",
		"mir",
		"mir/rpkg.sha256",
		"mir/sources.sha256",
		"specs",
		"proofs",
	] {
		println!("cargo::rerun-if-changed={path}");
	}
	if !Path::new("Cargo.toml.orig").try_exists().unwrap() {
		assert!(
			env::var("SNEK_ALLOW_MATERIALIZED").as_deref() == Ok("1")
				|| !Path::new("src/generated").try_exists().unwrap(),
			"unexpected src/generated in a Git checkout"
		);
		return false;
	}
	println!("cargo::rerun-if-changed=src/generated");
	for path in ["src/generated/manifest.sha256", "mir/sources.sha256"] {
		assert!(Path::new(path).is_file(), "missing {path}");
	}
	let root = fs::read_to_string("src/generated/lib.rs").expect("missing src/generated/lib.rs");
	let hashes = fs::read_to_string("mir/rpkg.sha256").expect("missing mir/rpkg.sha256");
	let mut entries = hashes.lines().filter_map(|line| line.strip_suffix("  rpkg.json"));
	let digest = entries.next().expect("missing MIR digest");
	assert!(
		entries.next().is_none()
			&& digest.len() == 64
			&& digest.bytes().all(|b| b.is_ascii_hexdigit())
			&& root
				.lines()
				.filter_map(|line| line.strip_prefix("// snek-rpkg-sha256: "))
				.eq([digest]),
		"wrong MIR in package"
	);
	assert_eq!(
		fs::read("snek.toml").expect("missing snek.toml"),
		fs::read("src/generated/snek.toml").expect("missing src/generated/snek.toml"),
		"stale exports in package"
	);
	true
}

fn main() {
	println!("cargo::rustc-check-cfg=cfg(mir2rs_scalar)");
	println!("cargo::rustc-check-cfg=cfg(mir2rs_test_sets)");
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("generated");

	// Cargo creates Cargo.toml.orig in an archive. Never use leftover
	// materialized files in a checkout.
	if packaged() {
		fs::create_dir_all(&out).unwrap();
		for file in ["lib.rs", "api.rs", "mir.rs", "rt.rs", "simd.rs"] {
			fs::copy(Path::new("src/generated").join(file), out.join(file)).unwrap();
		}
	} else {
		for path in ["../snek.toml", "../just/rattle.py"] {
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
