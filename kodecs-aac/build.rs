//! Git builds translate the proven MIR. Archives already contain that translation.
#![forbid(unsafe_code)]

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

fn main() {
	println!("cargo::rustc-check-cfg=cfg(mir2rs_scalar)");
	println!("cargo::rerun-if-changed=mir/rpkg.sha256");
	println!("cargo::rerun-if-changed=snek.toml");
	let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
	let generated = PathBuf::from("src/generated");
	if generated.exists() {
		println!("cargo::rerun-if-changed=src/generated");
		let root = fs::read_to_string(generated.join("lib.rs")).unwrap();
		let hashes = fs::read_to_string("mir/rpkg.sha256").unwrap();
		let digest = hashes
			.lines()
			.find_map(|line| line.strip_suffix("  rpkg.json"))
			.unwrap();
		assert!(
			root.lines()
				.any(|line| line.strip_prefix("// snek-rpkg-sha256: ") == Some(digest)),
			"stale generated Rust"
		);
		assert_eq!(
			fs::read("snek.toml").unwrap(),
			fs::read(generated.join("snek.toml")).unwrap()
		);
		for file in ["api.rs", "mir.rs", "rt.rs", "simd.rs"] {
			fs::copy(generated.join(file), out.join(file)).unwrap();
		}
	} else {
		println!("cargo::rerun-if-changed=../snek.toml");
		println!("cargo::rerun-if-changed=../just/rattle.py");
		for path in ["mir", "proofs", "specs", "../rattle/rbsp"] {
			println!("cargo::rerun-if-changed={path}");
		}
		watch_rattle_sources("src");
		let status = Command::new("python")
			.current_dir("..")
			.args(["just/rattle.py", "emit", "kodecs_aac"])
			.arg(&out)
			.status()
			.expect("a Git checkout needs Python and snek");
		assert!(status.success(), "failed to translate kodecs-aac MIR");
	}
	// mir2rs uses crate-relative paths. Keep the generated API private and
	// re-export only the stable surface from the Rust shell.
	fs::write(
		out.join("modules.rs"),
		r#"
pub(crate) mod api;
pub(crate) mod mir;
#[allow(dead_code, improper_ctypes_definitions, unused_imports, unused_macros, reason = "shared mir2rs runtime")]
pub(crate) mod rt;
#[allow(dead_code, unexpected_cfgs, unused_unsafe, reason = "shared mir2rs SIMD dispatch")]
pub(crate) mod simd;
"#,
	)
	.unwrap();
}
