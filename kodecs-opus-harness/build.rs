//! Builds C libopus 1.3.1 and 1.6.1 as shared libraries, and 1.3.1's `opus_compare`, from the
//! source tarballs `just fetch` unpacks (see `/inputs.txt`), and points the crate at them and
//! at RFC 8251's test vectors.
//!
//! Each library is built as unsafe-libopus's c2rust input was, without SIMD or runtime CPU
//! detection, and without floating-point contraction, which Rust never does, so scalar float
//! code in Rust can match it bit for bit. The defines are what `./configure --disable-asm
//! --disable-rtcd --disable-intrinsics` writes to `config.h` on Linux, so every OS builds the
//! same code. Shared libraries, loaded at runtime, let both releases' identical symbols share
//! one process.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
	let manifest_dir = PathBuf::from(env("CARGO_MANIFEST_DIR"));
	let inputs_path = manifest_dir.join("../inputs.txt");
	println!("cargo:rerun-if-changed={}", inputs_path.display());
	println!("cargo:rerun-if-changed=build.rs");
	let inputs = Inputs::read(&inputs_path);

	let out = PathBuf::from(env("OUT_DIR"));
	let target = Target::new();

	for (version, var, extra) in [
		("1.3.1", "LIBOPUS_1_3_1", &[][..]),
		// Configure's defaults from 1.5 on.
		(
			"1.6.1",
			"LIBOPUS_1_6_1",
			&[
				("FLOAT_APPROX", "1"),
				("ENABLE_RES24", "1"),
				("DISABLE_DEBUG_FLOAT", "1"),
			][..],
		),
	] {
		let name = format!("libopus-{version}");
		let src = inputs.unpacked(&name);
		let library = target.libopus(&src, &out.join(&name), version, extra);
		println!("cargo:rustc-env={var}={}", library.display());
	}

	// opus_compare is a program of its own; configure builds it with the library's flags.
	let manifest = manifest_dir.join("opus_compare.manifest");
	println!("cargo:rerun-if-changed={}", manifest.display());
	let compare = target.program(
		&inputs.unpacked("libopus-1.3.1").join("src/opus_compare.c"),
		&out.join("opus-compare"),
		&manifest,
	);
	println!("cargo:rustc-env=OPUS_COMPARE={}", compare.display());

	// Read only when a test runs, so a build needs the vectors no sooner.
	println!(
		"cargo:rustc-env=OPUS_TESTVECTORS={}",
		inputs.dir("opus-testvectors").display()
	);
}

fn env(var: &str) -> String {
	std::env::var(var).unwrap_or_else(|_| panic!("cargo sets {var}"))
}

/// `/inputs.txt`, resolved against the cache `just fetch` fills.
struct Inputs {
	cache: PathBuf,
	/// Each input's name and SHA-256.
	entries: Vec<(String, String)>,
}

impl Inputs {
	fn read(path: &Path) -> Self {
		let text = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
		let entries = text
			.lines()
			.filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
			.map(|line| {
				let fields: Vec<&str> = line.split_whitespace().collect();
				let [name, sha256, _url] = fields[..] else {
					panic!("{}: expected `name sha256 url`, got {line:?}", path.display());
				};
				(name.to_owned(), sha256.to_owned())
			})
			.collect();
		Self {
			cache: cache_dir(),
			entries,
		}
	}

	/// Where `just fetch` unpacks input `name`, whether or not it has.
	fn dir(&self, name: &str) -> PathBuf {
		let (_, sha256) = self
			.entries
			.iter()
			.find(|(entry, _)| entry == name)
			.unwrap_or_else(|| panic!("inputs.txt lists no {name}"));
		self.cache.join(sha256)
	}

	/// Input `name`'s unpacked directory, which must exist.
	fn unpacked(&self, name: &str) -> PathBuf {
		let dir = self.dir(name);
		assert!(
			dir.is_dir(),
			"{name} is missing from {}: run `just fetch`",
			dir.display()
		);
		dir
	}
}

/// `${XDG_CACHE_HOME:-~/.cache}/kodecs`, as the justfile's `fetch` computes it.
fn cache_dir() -> PathBuf {
	for var in ["XDG_CACHE_HOME", "HOME", "USERPROFILE"] {
		println!("cargo:rerun-if-env-changed={var}");
	}
	let base = match std::env::var_os("XDG_CACHE_HOME") {
		Some(dir) if !dir.is_empty() => PathBuf::from(dir),
		_ => std::env::home_dir()
			.expect("no home directory for the input cache")
			.join(".cache"),
	};
	base.join("kodecs")
}

/// The C toolchain for the crate's target.
struct Target {
	triple: String,
	msvc: bool,
	windows: bool,
	apple: bool,
}

impl Target {
	fn new() -> Self {
		let triple = env("TARGET");
		Self {
			msvc: env("CARGO_CFG_TARGET_ENV") == "msvc",
			windows: env("CARGO_CFG_TARGET_OS") == "windows",
			apple: env("CARGO_CFG_TARGET_VENDOR") == "apple",
			triple,
		}
	}

	/// A compiler with the flags every libopus object, `opus_compare`'s included, takes.
	fn build(&self, out: &Path) -> cc::Build {
		let mut build = cc::Build::new();
		build
			.out_dir(out)
			// The release flags configure uses, whatever the profile: unoptimized, the C
			// references would take most of the tests' time.
			.opt_level(2)
			.debug(false)
			.warnings(false);
		if self.msvc {
			// MSVC contracts nothing under its default /fp:precise; spelled out so a changed
			// default cannot slip in.
			build.flag("/fp:precise");
		} else {
			build.flag("-ffp-contract=off").flag("-fvisibility=hidden");
			if std::env::var("CARGO_CFG_SANITIZE").is_ok_and(|flags| flags.split(',').any(|flag| flag == "address")) {
				// cc adds AddressSanitizer to C builds by default when Rust enables it.
				// A shared library linked by GCC would load a second ASan runtime.
				build.flag("-fno-sanitize=address");
			}
		}
		build
	}

	/// Build release `version`'s tarball, unpacked at `src`, into a shared library under `out`,
	/// with `extra` defines on top of those both releases take.
	fn libopus(&self, src: &Path, out: &Path, version: &str, extra: &[(&str, &str)]) -> PathBuf {
		let obj = out.join("obj");
		let mut build = self.build(&obj);
		for dir in ["include", "celt", "silk", "silk/float"] {
			build.include(src.join(dir));
		}
		build
			.define("OPUS_BUILD", None)
			.define("ENABLE_HARDENING", "1")
			// What opus_get_version_string reports, which the harness checks on load.
			.define("PACKAGE_VERSION", format!("\"{version}\"").as_str());
		if self.msvc {
			// MSVC has no variable-length arrays.
			build.define("USE_ALLOCA", "1");
		} else {
			build
				.define("VAR_ARRAYS", "1")
				.define("HAVE_LRINT", "1")
				.define("HAVE_LRINTF", "1");
		}
		if self.windows {
			// Elsewhere the headers export the API by visibility, which a DLL does not use.
			build.define("OPUS_EXPORT", "__declspec(dllexport)");
		}
		for (name, value) in extra {
			build.define(name, *value);
		}
		// The float build's sources, as the release's Makefile.am lists them without SIMD.
		for (file, var) in [
			("celt_sources.mk", "CELT_SOURCES"),
			("silk_sources.mk", "SILK_SOURCES"),
			("silk_sources.mk", "SILK_SOURCES_FLOAT"),
			("opus_sources.mk", "OPUS_SOURCES"),
			("opus_sources.mk", "OPUS_SOURCES_FLOAT"),
		] {
			for source in make_var(&src.join(file), var) {
				build.file(src.join(source));
			}
		}
		let objects = build.compile_intermediates();

		let name = format!("opus-{version}");
		let library = if self.windows {
			out.join(format!("{name}.dll"))
		} else if self.apple {
			out.join(format!("lib{name}.dylib"))
		} else {
			out.join(format!("lib{name}.so"))
		};
		let mut link = self.linker(&build);
		if self.msvc {
			// Repeating the checkout path for every object can exceed Windows' command-line limit.
			let relative_objects = objects
				.iter()
				.map(|path| path.strip_prefix(&obj).expect("cc object under obj"));
			link.current_dir(&obj)
				.args(["/NOLOGO", "/DLL"])
				.arg(format!("/OUT:{}", library.display()))
				.args(relative_objects);
		} else {
			link.arg(if self.apple { "-dynamiclib" } else { "-shared" })
				.arg("-o")
				.arg(&library)
				.args(objects);
			if !self.apple {
				link.arg("-lm");
			}
		}
		run(link);
		library
	}

	/// Build the single C file `source` into a program of the same name under `out`.
	fn program(&self, source: &Path, out: &Path, manifest: &Path) -> PathBuf {
		let mut build = self.build(&out.join("obj"));
		let objects = build.file(source).compile_intermediates();
		let program = out
			.join(source.file_stem().unwrap())
			.with_extension(if self.windows { "exe" } else { "" });
		let mut link = self.linker(&build);
		if self.msvc {
			// opus_compare uses narrow argv and fopen, including for paths outside the system code page.
			link.args(["/NOLOGO", "/MANIFEST:EMBED"])
				.arg(format!("/MANIFESTINPUT:{}", manifest.display()))
				.arg(format!("/OUT:{}", program.display()));
		} else {
			link.arg("-o").arg(&program);
		}
		link.args(&objects);
		if !self.msvc && !self.apple {
			link.arg("-lm");
		}
		run(link);
		program
	}

	/// MSVC's `link.exe`, or else the compiler driver, which links what it compiled.
	fn linker(&self, build: &cc::Build) -> Command {
		if self.msvc {
			cc::windows_registry::find(&self.triple, "link.exe").expect("MSVC's link.exe, beside its compiler")
		} else {
			build.get_compiler().to_command()
		}
	}
}

/// The words of make variable `var` in `path`, following line continuations.
fn make_var(path: &Path, var: &str) -> Vec<String> {
	let text = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
	let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
	let value = joined
		.lines()
		.find_map(|line| {
			let (name, value) = line.split_once('=')?;
			(name.trim() == var).then_some(value)
		})
		.unwrap_or_else(|| panic!("{} sets no {var}", path.display()));
	let words: Vec<String> = value.split_whitespace().map(str::to_owned).collect();
	assert!(!words.is_empty(), "{} sets {var} to nothing", path.display());
	words
}

fn run(mut command: Command) {
	let status = command
		.status()
		.unwrap_or_else(|err| panic!("running {command:?}: {err}"));
	assert!(status.success(), "{command:?} failed: {status}");
}
