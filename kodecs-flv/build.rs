//! Translate the proven Rattle core for a Git build, or validate its materialized
//! source when Cargo is compiling a crates.io archive.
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
	for path in ["snek.toml", "mir"] {
		println!("cargo::rerun-if-changed={path}");
	}
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).to_owned();
	let generated = if Path::new("Cargo.toml.orig").exists() {
		println!("cargo::rerun-if-changed=src/generated");
		validate();
		env::current_dir().unwrap().join("src/generated")
	} else {
		let dir = out.join("generated");
		emit(&dir);
		dir
	};
	// The generated root re-exports every entry point. Bind its four modules
	// privately instead so only the shell's API is public.
	let mut modules = String::new();
	for name in ["api", "mir", "rt", "simd"] {
		let file = generated.join(format!("{name}.rs"));
		modules.push_str(&format!(
			r#"
#[allow(
    unsafe_code, unreachable_pub, dead_code, unused_imports, unused_macros,
    unused_unsafe, improper_ctypes_definitions,
    clippy::allow_attributes, clippy::allow_attributes_without_reason,
    reason = "private mir2rs translation and shared runtime"
)]
#[path = {file:?}]
mod {name};
"#
		));
	}
	fs::write(out.join("modules.rs"), modules).unwrap();
}

/// Check that the packaged Rust came from the recorded MIR and exports.
fn validate() {
	let root = fs::read_to_string("src/generated/lib.rs").expect("missing materialized Rust");
	let hashes = fs::read_to_string("mir/rpkg.sha256").unwrap();
	let hash = hashes
		.lines()
		.find_map(|line| line.strip_suffix("  rpkg.json"))
		.expect("missing MIR hash");
	assert!(
		root.lines()
			.any(|line| line.strip_prefix("// snek-rpkg-sha256: ") == Some(hash)),
		"wrong MIR in package"
	);
	assert_eq!(
		fs::read("snek.toml").unwrap(),
		fs::read("src/generated/snek.toml").unwrap(),
		"stale exports in package"
	);
}

fn emit(out: &Path) {
	watch_rattle_sources("src");
	for path in ["../snek.toml", "../just/rattle.py", "proofs", "specs"] {
		println!("cargo::rerun-if-changed={path}");
	}
	let status = Command::new("python")
		.current_dir("..")
		.args(["just/rattle.py", "emit", "kodecs_flv"])
		.arg(out)
		.status()
		.expect("Git builds require Python and snek in the development shell");
	assert!(status.success(), "failed to emit Rust from kodecs_flv MIR");
}
