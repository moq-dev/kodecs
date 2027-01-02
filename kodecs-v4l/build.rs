//! Translate the proven Rattle core for Git builds, or validate its materialized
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
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).to_owned();
	let generated = if packaged() {
		env::current_dir().unwrap().join("src/generated")
	} else {
		let dir = out.join("generated");
		emit(&dir);
		dir
	};
	let mut modules = String::new();
	for name in ["api", "mir", "rt"] {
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
	// This core has no SIMD entry points. mir2rs keeps the shared `simd` import
	// in its MIR module, so provide the zero-use build marker without compiling
	// the SIMD runtime, which requires Rust 2024 syntax.
	modules.push_str(
		r#"
#[expect(dead_code, reason = "mir2rs build marker for a scalar-only core")]
mod simd {
    pub const BUILD: () = ();
}
"#,
	);
	fs::write(out.join("modules.rs"), modules).unwrap();
}

fn emit(out: &Path) {
	watch_rattle_sources("src");
	for path in ["../snek.toml", "../just/rattle.py", "proofs", "specs", "mir"] {
		println!("cargo::rerun-if-changed={path}");
	}
	let status = Command::new("python")
		.current_dir("..")
		.args(["just/rattle.py", "emit", "kodecs_v4l"])
		.arg(out)
		.status()
		.expect("Git builds require Python and the snek release pinned in the root snek.toml");
	assert!(status.success(), "failed to emit Rust from kodecs_v4l MIR");
}
