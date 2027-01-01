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

	let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
	// `snek rs emit` owns this whole folder, and refuses one with any other file.
	let out = out_dir.join("generated");
	let generated = PathBuf::from("src/generated");
	if packaged() {
		fs::create_dir_all(&out).unwrap();
		for file in ["api.rs", "mir.rs", "rt.rs", "simd.rs"] {
			fs::write(out.join(file), fs::read(generated.join(file)).unwrap()).unwrap();
		}
	} else {
		println!("cargo::rerun-if-changed=../snek.toml");
		println!("cargo::rerun-if-changed=../just/rattle.py");
		println!("cargo::rerun-if-changed=../rattle/rbsp");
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
