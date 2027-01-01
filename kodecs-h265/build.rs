//! Git builds translate verified MIR. Packaged builds check the embedded MIR digest and
//! export manifest before compiling the Rust materialized at release time.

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
	println!("cargo::rustc-check-cfg=cfg(rattle_packaged)");
	println!("cargo::rerun-if-changed=snek.toml");
	println!("cargo::rerun-if-changed=mir/rpkg.sha256");
	// Cargo adds Cargo.toml.orig to the archive. Never compile a translator's
	// leftover working copy in a Git checkout or dependency.
	if Path::new("Cargo.toml.orig").is_file() && Path::new("src/generated/lib.rs").is_file() {
		println!("cargo::rerun-if-changed=src/generated");
		println!("cargo::rustc-cfg=rattle_packaged");
		write_generated_shim(Path::new("src/generated"));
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
		return;
	}

	for path in [
		"../snek.toml",
		"../just/rattle.py",
		"../rattle/rbsp",
		"proofs",
		"specs",
		"mir",
	] {
		println!("cargo::rerun-if-changed={path}");
	}
	watch_rattle_sources("src");

	// The workspace driver verifies source records and fetches the pinned MIR
	// even when a Git dependency is built without running the workspace recipes.
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("generated");
	let mut emit = Command::new("python");
	emit.current_dir("..")
		.args(["just/rattle.py", "emit", "kodecs_h265"])
		.arg(&out);
	if matches!(env::var("OPT_LEVEL").unwrap().as_str(), "s" | "z") {
		emit.arg("--size");
	}
	assert!(
		emit.status()
			.expect("Git builds require the workspace Python and snek toolchain")
			.success(),
		"Rattle translation failed. After editing Rattle sources run just rattle-prove on x86-64 or ARM64 Linux, or ARM64 macOS"
	);
	write_generated_shim(&out);
}

/// Make the translated files real modules at the crate root. `include!` would
/// put them inside an item, where their crate-level attributes and docs are
/// rejected by rustc. A generated `#[path]` shim keeps those attributes intact
/// while still allowing Git builds to use the fresh files in `OUT_DIR`.
fn write_generated_shim(generated: &Path) {
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("generated_shim.rs");
	let path = |name: &str| generated.join(name).canonicalize().unwrap();
	let source = format!(
		"#[path = {mir:?}]\nmod mir;\n#[allow(dead_code, improper_ctypes_definitions, unused_imports, unused_macros, reason = \"no crate needs all of it\")]\n#[path = {rt:?}]\nmod rt;\n#[allow(dead_code, unused_unsafe, reason = \"no crate needs all of it\")]\n#[path = {simd:?}]\nmod simd;\n#[path = {api:?}]\nmod api;\n",
		mir = path("mir.rs").display().to_string(),
		rt = path("rt.rs").display().to_string(),
		simd = path("simd.rs").display().to_string(),
		api = path("api.rs").display().to_string(),
	);
	fs::write(out, source).expect("write generated module shim");
}
