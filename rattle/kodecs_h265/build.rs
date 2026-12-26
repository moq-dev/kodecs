//! Has `snek` write the Rust of this crate's proven MIR, unless the package has it already, as each published one does. Then this
//! only checks that it is of the same MIR, `snek.toml` and translator.

use std::{env, fs, path::Path, process::Command};

fn main() {
	println!("cargo::rustc-check-cfg=cfg(rattle_packaged)");
	println!("cargo::rerun-if-changed=snek.toml");
	println!("cargo::rerun-if-changed=mir/rpkg.sha256");
	// Cargo adds Cargo.toml.orig to the archive. Never compile a translator's
	// leftover working copy in a Git checkout or dependency.
	if Path::new("Cargo.toml.orig").exists() {
		println!("cargo::rerun-if-changed=src/generated");
		println!("cargo::rustc-cfg=rattle_packaged");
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

	for path in ["../../snek.toml", "../rbsp", "src", "proofs", "specs", "mir"] {
		println!("cargo::rerun-if-changed={path}");
	}
	println!("cargo::rerun-if-env-changed=PATH");
	let folders = env::var_os("PATH").unwrap_or_default();
	let mut found = env::split_paths(&folders).map(|it| it.join(format!("snek{}", env::consts::EXE_SUFFIX)));
	if let Some(snek) = found.find(|it| it.is_file()) {
		println!("cargo::rerun-if-changed={}", snek.display());
	}
	// A git dependency may be built without ever running the workspace recipes.
	// fetch checks the source records and reuses an already proven local MIR.
	let fetched = Command::new("snek")
		.args(["fetch", "kodecs_h265"])
		.status()
		.expect("Git builds require snek-v0.1.0 from https://github.com/kixel-ai/rattle2");
	assert!(
		fetched.success(),
		"snek fetch failed. For a new MIR run just rattle-check on x86-64 Linux"
	);
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("generated");
	let mut snek = Command::new("snek");
	snek.args(["rs", "emit", "kodecs_h265", "--out"]).arg(out);
	if matches!(env::var("OPT_LEVEL").unwrap().as_str(), "s" | "z") {
		snek.arg("--size");
	}
	assert!(snek.status().unwrap().success(), "snek rs emit failed");
}
