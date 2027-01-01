//! Translate the proven Rattle core for Git builds and validate materialized
//! sources in crates.io archives.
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
	if Path::new("Cargo.toml.orig").is_file() {
		println!("cargo::rerun-if-changed=src/generated");
		println!("cargo::rustc-cfg=rattle_packaged");
		let generated = fs::read_to_string("src/generated/lib.rs").expect("missing materialized Rust");
		let digest = fs::read_to_string("mir/rpkg.sha256").expect("missing MIR hash");
		let digest = digest
			.lines()
			.find_map(|line| line.strip_suffix("  rpkg.json"))
			.expect("missing MIR digest");
		assert!(
			generated
				.lines()
				.any(|line| line.strip_prefix("// snek-rpkg-sha256: ") == Some(digest)),
			"wrong MIR in package"
		);
		assert_eq!(
			fs::read("snek.toml").expect("missing snek manifest"),
			fs::read("src/generated/snek.toml").expect("stale exports in package")
		);
		return;
	}

	for path in ["../snek.toml", "../just/rattle.py", "../rattle/rbsp", "mir", "proofs"] {
		println!("cargo::rerun-if-changed={path}");
	}
	watch_rattle_sources("src");
	let out = Path::new(&env::var_os("OUT_DIR").expect("Cargo did not provide OUT_DIR")).join("generated");
	let status = Command::new("python")
		.current_dir("..")
		.args(["just/rattle.py", "emit", "kodecs_mpegts"])
		.arg(out)
		.status()
		.expect("Git builds require Python and snek from the workspace dev shell");
	assert!(
		status.success(),
		"Rattle translation failed. After editing .rt sources run just rattle-prove on x86-64 or ARM64 Linux, or ARM64 macOS"
	);
}
