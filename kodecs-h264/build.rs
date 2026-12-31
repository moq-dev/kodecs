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

fn main() {
	println!("cargo::rustc-check-cfg=cfg(mir2rs_scalar)");
	let out = env::var_os("OUT_DIR").unwrap();
	let out = Path::new(&out);
	let generated = if Path::new("Cargo.toml.orig").exists() {
		println!("cargo::rerun-if-changed=src/generated");
		println!("cargo::rerun-if-changed=mir/rpkg.sha256");
		println!("cargo::rerun-if-changed=snek.toml");
		let root = fs::read_to_string("src/generated/lib.rs").expect("missing materialized Rattle Rust");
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
			"stale Rattle exports"
		);
		env::current_dir().unwrap().join("src/generated")
	} else {
		for path in [
			"../snek.toml",
			"../just/rattle.py",
			"../rattle/rbsp",
			"snek.toml",
			"proofs",
			"specs",
			"mir",
		] {
			println!("cargo::rerun-if-changed={path}");
		}
		// Only Rattle sources enter the translation. Packaging temporarily adds
		// src/generated, which must not invalidate a concurrent Git build.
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
		let module = if name == "simd" { "simd_runtime" } else { name };
		modules.push_str(&format!(
			r#"
			#[allow(dead_code, unused_imports, unused_macros, unused_unsafe, unexpected_cfgs,
				improper_ctypes_definitions, clippy::allow_attributes, clippy::allow_attributes_without_reason,
				reason = "mir2rs emits a common runtime and its own lint attributes")]
			#[path = {path:?}]
			mod {module};
		"#
		));
	}
	fs::write(out.join("modules.rs"), modules).unwrap();
}
