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
	println!("cargo::rustc-check-cfg=cfg(rattle_packaged)");

	// Cargo adds Cargo.toml.orig to the archive. Never compile a translator's
	// leftover working copy in a Git checkout or dependency.
	if packaged() {
		println!("cargo::rustc-cfg=rattle_packaged");
		write_generated_shim(Path::new("src/generated"));
		return;
	}

	for path in ["../snek.toml", "../just/rattle.py", "../rattle/rbsp"] {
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
