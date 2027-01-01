//! Translate the proven Rattle core for a Git build, or validate its materialized
//! source when Cargo is compiling a crates.io archive.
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
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).to_owned();
	let generated = if Path::new("Cargo.toml.orig").is_file() {
		env::current_dir().unwrap().join("src/generated")
	} else {
		let dir = out.join("generated");
		emit(&dir);
		dir
	};
	// The generated root re-exports every helper. Bind the four modules
	// privately instead, keeping the driver's Rust API unchanged.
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
	println!("cargo::rerun-if-changed=snek.toml");
	println!("cargo::rerun-if-changed=mir/rpkg.sha256");
	if Path::new("Cargo.toml.orig").is_file() {
		println!("cargo::rerun-if-changed=src/generated");
		let root = fs::read_to_string("src/generated/lib.rs").expect("missing materialized Rust");
		let hashes = fs::read_to_string("mir/rpkg.sha256").expect("missing MIR hash");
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
	}
}

fn emit(out: &Path) {
	for path in ["../snek.toml", "../just/rattle.py", "proofs", "specs", "mir"] {
		println!("cargo::rerun-if-changed={path}");
	}
	// Watching all of src would translate again after every edit to the Rust shell.
	// A new Rattle module also changes the file that declares it.
	watch_rattle_sources("src");
	let status = Command::new("python")
		.args(["just/rattle.py", "emit", "kodecs_srt"])
		.arg(out)
		.current_dir("..")
		.status()
		.expect("Git builds require Python and the snek release pinned in the root snek.toml");
	assert!(
		status.success(),
		"snek rs emit failed. After editing Rattle sources run just rattle-prove on x86-64 or ARM64 Linux, or ARM64 macOS"
	);
}
