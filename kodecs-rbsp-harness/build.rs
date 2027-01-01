use std::{env, path::Path, process::Command};

fn main() {
	for path in ["../rattle/rbsp", "../snek.toml", "../just/rattle.py"] {
		println!("cargo::rerun-if-changed={path}");
	}
	println!("cargo::rustc-check-cfg=cfg(mir2rs_scalar)");
	println!("cargo::rustc-check-cfg=cfg(mir2rs_test_sets)");
	let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("generated");
	let status = Command::new("python")
		.current_dir("..")
		.args(["just/rattle.py", "emit", "rbsp"])
		.arg(out)
		.status()
		.expect("RBSP tests require the workspace Python and snek toolchain");
	assert!(status.success(), "failed to translate rbsp");
}
