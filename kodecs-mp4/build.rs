//! Compile the checked native core in a checkout and validate materialized Rust in a package.
use std::{env, fs, path::PathBuf, process::Command};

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

fn main() -> std::io::Result<()> {
	println!("cargo::rustc-check-cfg=cfg(mir2rs_scalar)");
	let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
	for path in ["mir", "snek.toml", "proofs"] {
		println!("cargo::rerun-if-changed={path}");
	}
	let dir = if PathBuf::from("Cargo.toml.orig").is_file() {
		println!("cargo::rerun-if-changed=src/generated");
		let path = env::current_dir()?.join("src/generated");
		let hashes = fs::read_to_string("mir/rpkg.sha256")?;
		let digest = hashes
			.lines()
			.find_map(|line| line.strip_suffix("  rpkg.json"))
			.ok_or_else(|| std::io::Error::other("missing MIR digest"))?;
		let generated = fs::read_to_string(path.join("lib.rs"))?;
		if !generated
			.lines()
			.any(|line| line.strip_prefix("// snek-rpkg-sha256: ") == Some(digest))
		{
			return Err(std::io::Error::other("wrong MIR in package"));
		}
		if fs::read("snek.toml")? != fs::read(path.join("snek.toml"))? {
			return Err(std::io::Error::other("stale snek.toml in package"));
		}
		path
	} else {
		println!("cargo::rerun-if-changed=../snek.toml");
		println!("cargo::rerun-if-changed=../just/rattle.py");
		watch_rattle_sources("src");
		let path = out.join("generated");
		let status = Command::new("python")
			.current_dir("..")
			.args(["just/rattle.py", "emit", "kodecs_mp4"])
			.arg(&path)
			.status()?;
		if !status.success() {
			return Err(std::io::Error::other("snek rs emit failed"));
		}
		path
	};
	// Retain the pinned translator's lint attributes and module layout while
	// keeping the low-level entry points private to this crate.
	let source = fs::read_to_string(dir.join("lib.rs"))?;
	let private = source
		.strip_suffix("pub use api::*;\n")
		.ok_or_else(|| std::io::Error::other("unexpected mir2rs root"))?;
	fs::write(
		out.join("private.rs"),
		private
			.replace(
				"mod api;",
				&format!("#[path = {:?}] pub(crate) mod api;", dir.join("api.rs")),
			)
			.replace("mod mir;", &format!("#[path = {:?}] mod mir;", dir.join("mir.rs")))
			.replace("mod rt;", &format!("#[path = {:?}] mod rt;", dir.join("rt.rs")))
			.replace("mod simd;", &format!("#[path = {:?}] mod simd;", dir.join("simd.rs"))),
	)
}
