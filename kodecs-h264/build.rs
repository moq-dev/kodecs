//! Git builds translate the checked MIR. Published packages already contain the translation.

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
	let out = env::var_os("OUT_DIR").unwrap();
	let out = Path::new(&out);
	let generated = if packaged() {
		env::current_dir().unwrap().join("src/generated")
	} else {
		for path in ["../snek.toml", "../just/rattle.py", "../rattle/rbsp"] {
			println!("cargo::rerun-if-changed={path}");
		}
		// Rust-only edits don't change the translation.
		watch_rattle_sources("src");
		let generated = out.join("generated");
		let mut emit = Command::new("python");
		emit.current_dir("..")
			.args(["just/rattle.py", "emit", "kodecs_h264"])
			.arg(&generated);
		if matches!(env::var("OPT_LEVEL").unwrap().as_str(), "s" | "z") {
			emit.arg("--size");
		}
		assert!(
			emit.status().expect("Git builds require Python and snek").success(),
			"Rattle translation failed"
		);
		generated
	};

	// mir2rs uses crate-relative paths. Mount its four modules privately at the root
	// so its standalone lib.rs cannot export implementation details from kodecs-h264.
	let mut modules = String::new();
	for name in ["api", "mir", "rt", "simd"] {
		let path = generated.join(format!("{name}.rs"));
		modules.push_str(&format!(
			r#"
			#[allow(dead_code, unused_imports, unused_macros, unused_unsafe,
				improper_ctypes_definitions, clippy::allow_attributes, clippy::allow_attributes_without_reason,
				reason = "mir2rs emits a common runtime and its own lint attributes")]
			#[path = {path:?}]
			mod {name};
		"#
		));
	}
	fs::write(out.join("modules.rs"), modules).unwrap();
}
