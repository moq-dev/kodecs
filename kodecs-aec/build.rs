//! Git builds translate the workspace's verified MIR. Archives contain Rust.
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
	let out = Path::new(&env::var_os("OUT_DIR").expect("OUT_DIR")).join("generated");

	if packaged() {
		fs::create_dir_all(&out).expect("create generated output");
		for file in ["lib.rs", "api.rs", "mir.rs", "rt.rs", "simd.rs"] {
			fs::write(
				out.join(file),
				fs::read(Path::new("src/generated").join(file)).expect("read generated source"),
			)
			.expect("write generated source");
		}
	} else {
		for path in ["../snek.toml", "../just/rattle.py"] {
			println!("cargo::rerun-if-changed={path}");
		}
		watch_rattle_sources("src");
		let mut emit = Command::new("python");
		emit.current_dir("..")
			.args(["just/rattle.py", "emit", "kodecs_aec"])
			.arg(&out);
		if matches!(env::var("OPT_LEVEL").unwrap_or_default().as_str(), "s" | "z") {
			emit.arg("--size");
		}
		assert!(
			emit.status().expect("Git builds require Python and snek").success(),
			"Rattle translation failed. Run just rattle-prove after editing the core"
		);
	}
	// mir2rs has no placement constructor (kixel-ai/snek#713). These records have only
	// numeric and boolean fields, with no Rattle invariant excluding zero. Have the
	// derive check all their fields, for both Git and packaged translations.
	const ZEROABLE: &[&str] = &[
		"Render",
		"Spectrum",
		"Aligner",
		"Band",
		"Path",
		"Canceller",
		"Suppressor",
		"Levels",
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
	let root = fs::read_to_string(out.join("lib.rs")).expect("generated lib.rs");
	// Keep the generated modules private. Only the validated shell is public.
	let (modules, _) = root.split_once("pub use api::*;").expect("mir2rs module declarations");
	fs::write(out.join("private.rs"), modules).expect("write private.rs");
}
