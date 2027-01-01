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
	println!("cargo::rustc-check-cfg=cfg(mir2rs_test_sets)");
	println!("cargo::rerun-if-changed=mir/rpkg.sha256");
	println!("cargo::rerun-if-changed=snek.toml");
	let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
	// `snek rs emit` owns this whole folder, and refuses one with any other file.
	let out = out_dir.join("generated");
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
		fs::create_dir_all(&out).unwrap();
		for file in ["api.rs", "mir.rs", "rt.rs", "simd.rs"] {
			fs::write(out.join(file), fs::read(generated.join(file)).unwrap()).unwrap();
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
	// mir2rs has no placement constructor (kixel-ai/snek#713). These records have only
	// numeric and boolean fields, with no Rattle invariant excluding zero. Have the
	// derive check all their fields, for both Git and packaged translations.
	const ZEROABLE: &[&str] = &[
		"State",
		"Voice",
		"Track",
		"Grid",
		"Scratch",
		"Points",
		"QmfScratch",
		"Matrix",
		"C",
		"High",
		"Stereo",
		"Power",
		"Mix",
		"SbrFrame",
		"Bands",
		"Side",
		"Parameters",
		"Indices",
		"Session",
		"Trace",
		"Core",
		"Replica",
		"Image",
		"Room",
	];
	for file in ["api.rs", "mir.rs"] {
		let path = out.join(file);
		let source = fs::read_to_string(&path).unwrap();
		let mut annotated = String::with_capacity(source.len());
		for line in source.split_inclusive('\n') {
			if let Some(decl) = line.strip_prefix("pub struct ") {
				let name = decl.split([' ', '(']).next().unwrap();
				// MIR prefixes type names with a translation-specific T<number>_.
				let name = name.split_once('_').map_or(name, |(_, ty)| ty);
				if ZEROABLE.contains(&name) {
					annotated.push_str("#[derive(bytemuck::Zeroable)]\n");
				}
			}
			annotated.push_str(line);
		}
		fs::write(path, annotated).unwrap();
	}
	// mir2rs uses crate-relative paths. Keep the generated API private and
	// re-export only the stable surface from the Rust shell.
	let mut modules = String::new();
	for (module, allow) in [
		("api", ""),
		("mir", ""),
		(
			"rt",
			"#[allow(dead_code, improper_ctypes_definitions, unused_imports, unused_macros, reason = \"shared mir2rs runtime\")]",
		),
		(
			"simd",
			"#[allow(dead_code, unused_unsafe, reason = \"shared mir2rs SIMD dispatch\")]",
		),
	] {
		let path = out.join(format!("{module}.rs"));
		modules.push_str(&format!("{allow}\n#[path = {path:?}]\npub(crate) mod {module};\n"));
	}
	fs::write(out_dir.join("modules.rs"), modules).unwrap();
}
