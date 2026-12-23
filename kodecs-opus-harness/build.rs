//! Builds C libopus 1.6.1 as a shared library, and its `opus_compare`, from the
//! source tarballs `just fetch` unpacks (see `/inputs.txt`), and points the crate at the program
//! and at RFC 8251's test vectors.
//!
//! Each library is built as kodecs-opus's scalar port runs, without SIMD or runtime CPU
//! detection, and without floating-point contraction, which Rust never does, so scalar float
//! code in Rust can match it bit for bit. The defines are what `./configure --disable-asm
//! --disable-rtcd --disable-intrinsics` writes to `config.h` on Linux, so every OS builds the
//! same code.
//!
//! 1.6.1 is also built as plain `./configure` builds it, with SIMD intrinsics, runtime CPU
//! detection, and the compiler's own contraction, so the benchmarks time libopus as it ships.
//! Where that contraction fuses scalar code too, 1.6.1 is built a third time with it but
//! without SIMD, so the SIMD build's encodes compare against a reference that rounds as it does
//! outside its kernels.
//!
//! Shared libraries, loaded at runtime, let every build's identical symbols share one process.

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

	// Configure's defaults from 1.5 on.
	let extra = [
		("FLOAT_APPROX", "1"),
		("ENABLE_RES24", "1"),
		("DISABLE_DEBUG_FLOAT", "1"),
	];
	let src = inputs.unpacked("libopus-1.6.1");
	let mut builds = vec![("opus-1.6.1", Flavor::Scalar)];
	println!("cargo::rustc-check-cfg=cfg(libopus_simd)");
	println!("cargo::rustc-check-cfg=cfg(libopus_contracted)");
	if target.has_simd() {
		builds.push(("opus-1.6.1-simd", Flavor::Simd));
		println!("cargo::rustc-cfg=libopus_simd");
		if target.contracts_scalar() {
			builds.push(("opus-1.6.1-contracted", Flavor::Contracted));
			println!("cargo::rustc-cfg=libopus_contracted");
		}
	}
	for (name, flavor) in builds {
		let dir = out.join(name);
		target.libopus(&src, &dir, name, "1.6.1", &extra, flavor);
		// Nothing links it: Cargo puts the directory on the loader's search path of what it runs, and
		// swole keeps it there for the copies `swole bench` and `swole sim` launch from elsewhere.
		println!("cargo:rustc-link-search=native={}", dir.display());
	}

	// opus_compare is a program of its own; configure builds it with the library's flags.
	let manifest = manifest_dir.join("opus_compare.manifest");
	println!("cargo:rerun-if-changed={}", manifest.display());
	let compare = target.program(
		&inputs.unpacked("libopus-1.6.1").join("src/opus_compare.c"),
		&out.join("opus-compare"),
		&manifest,
	);
	// Keep the checkout out of test binaries so swole can replay them across worktrees.
	// Cargo puts OUT_DIR at <profile>/build/<package>-<hash>/out.
	let profile = out.ancestors().nth(3).unwrap();
	println!(
		"cargo:rustc-env=OPUS_COMPARE={}",
		compare.strip_prefix(profile).unwrap().display()
	);

	// Read only when a test runs, so a build needs the vectors no sooner.
	println!(
		"cargo:rustc-env=OPUS_TESTVECTORS_SHA256={}",
		inputs.sha256("opus-testvectors")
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

	fn sha256(&self, name: &str) -> &str {
		let (_, sha256) = self
			.entries
			.iter()
			.find(|(entry, _)| entry == name)
			.unwrap_or_else(|| panic!("inputs.txt lists no {name}"));
		sha256
	}

	/// Input `name`'s unpacked directory, which must exist.
	fn unpacked(&self, name: &str) -> PathBuf {
		let dir = self.cache.join(self.sha256(name));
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

/// How a libopus build rounds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flavor {
	/// Without SIMD or floating-point contraction, as kodecs-opus's scalar port runs.
	Scalar,
	/// Without SIMD, contracting as the compiler does by default, as [`Flavor::Simd`] does.
	Contracted,
	/// With SIMD, as `./configure` builds it by default.
	Simd,
}

/// Sources compiled with flags of their own: make variables, then the flags for GCC and Clang,
/// then those for MSVC.
type Group = (
	&'static [(&'static str, &'static str)],
	&'static [&'static str],
	&'static [&'static str],
);

/// The C toolchain for the crate's target.
struct Target {
	triple: String,
	arch: String,
	msvc: bool,
	windows: bool,
	apple: bool,
	linux: bool,
}

impl Target {
	fn new() -> Self {
		let triple = env("TARGET");
		Self {
			msvc: env("CARGO_CFG_TARGET_ENV") == "msvc",
			windows: env("CARGO_CFG_TARGET_OS") == "windows",
			apple: env("CARGO_CFG_TARGET_VENDOR") == "apple",
			linux: env("CARGO_CFG_TARGET_OS") == "linux",
			arch: env("CARGO_CFG_TARGET_ARCH"),
			triple,
		}
	}

	/// A compiler with the flags every libopus object, `opus_compare`'s included, takes, which
	/// contracts no floating-point expression when `exact`.
	fn build(&self, out: &Path, exact: bool) -> cc::Build {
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
			build.flag("-fvisibility=hidden");
			if exact {
				build.flag("-ffp-contract=off");
			}
			if std::env::var("CARGO_CFG_SANITIZE").is_ok_and(|flags| flags.split(',').any(|flag| flag == "address")) {
				// cc adds AddressSanitizer to C builds by default when Rust enables it.
				// A shared library linked by GCC would load a second ASan runtime.
				build.flag("-fno-sanitize=address");
			}
		}
		build
	}

	/// Build release `version`'s tarball, unpacked at `src`, into shared library `name` under
	/// `out`, with `extra` defines on top of those every release takes, as `flavor`.
	fn libopus(&self, src: &Path, out: &Path, name: &str, version: &str, extra: &[(&str, &str)], flavor: Flavor) {
		let obj = out.join("obj");
		let mut build = self.build(&obj, flavor == Flavor::Scalar);
		// The SIMD sources include headers by paths relative to the top directory, and the
		// AArch64 ones `silk/fixed`'s, as the Makefile's include path allows.
		build.include(src);
		for dir in ["include", "celt", "silk", "silk/float", "silk/fixed"] {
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
		let groups = if flavor == Flavor::Simd {
			self.simd(&mut build)
		} else {
			&[]
		};
		let base = build.clone();
		if flavor == Flavor::Simd && self.arch == "aarch64" {
			// Stands in for armcpu.c, whose Linux detection reads /proc/cpuinfo, which swole test's
			// sandbox refuses. NEON (3) is always there, and DOTPROD (4) picks the same kernels.
			std::fs::create_dir_all(out).unwrap();
			let source = out.join("select_arch.c");
			std::fs::write(&source, "int opus_select_arch(void) { return 3; }\n").unwrap();
			build.file(source);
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
		let mut objects = build.compile_intermediates();
		for (vars, gnu, msvc) in groups {
			let mut group = base.clone();
			for flag in if self.msvc { *msvc } else { *gnu } {
				group.flag(*flag);
			}
			for (file, var) in *vars {
				for source in make_var(&src.join(file), var) {
					if source != "celt/arm/armcpu.c" {
						group.file(src.join(source));
					}
				}
			}
			objects.extend(group.compile_intermediates());
		}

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
	}

	/// Whether [`Self::simd`] knows configure's SIMD defaults for this target: x86-64 detects its
	/// CPU with `cpuid` on any OS, and AArch64 always has the NEON it uses. Elsewhere only the
	/// scalar build is made, and nothing benchmarks SIMD.
	fn has_simd(&self) -> bool {
		match self.arch.as_str() {
			"x86_64" => true,
			"aarch64" => self.linux || self.apple || self.msvc,
			_ => false,
		}
	}

	/// Whether the compiler's default contraction fuses scalar float code, which only a baseline
	/// instruction set with fused multiply-add allows: AArch64's under GCC or Clang. MSVC
	/// contracts nothing under `/fp:precise`, and x86-64 has FMA only in the AVX2 kernels, which
	/// are SIMD.
	fn contracts_scalar(&self) -> bool {
		self.arch == "aarch64" && !self.msvc
	}

	/// Defines what `./configure` enables by default for the target's SIMD, returning the
	/// sources it adds. x86-64 always has SSE2 and detects SSE4.1 and AVX2 at runtime; AArch64
	/// always has NEON, and only the deep-learning code, left out here, uses DOTPROD.
	/// `OPUS_HAVE_RTCD` matters on AArch64 even so: without it, SILK's headers pick NEON kernels
	/// only for 32-bit ARM's inline assembly and call the C quantizer.
	fn simd(&self, build: &mut cc::Build) -> &'static [Group] {
		match self.arch.as_str() {
			"x86_64" => {
				for name in [
					"OPUS_HAVE_RTCD",
					"OPUS_X86_MAY_HAVE_SSE",
					"OPUS_X86_PRESUME_SSE",
					"OPUS_X86_MAY_HAVE_SSE2",
					"OPUS_X86_PRESUME_SSE2",
					"OPUS_X86_MAY_HAVE_SSE4_1",
					"OPUS_X86_MAY_HAVE_AVX2",
				] {
					build.define(name, "1");
				}
				if !self.msvc {
					// MSVC's `__cpuid` needs no method.
					build.define("CPU_INFO_BY_ASM", "1");
				}
				&[
					(
						&[
							("celt_sources.mk", "CELT_SOURCES_X86_RTCD"),
							("silk_sources.mk", "SILK_SOURCES_X86_RTCD"),
							("celt_sources.mk", "CELT_SOURCES_SSE"),
							("celt_sources.mk", "CELT_SOURCES_SSE2"),
						],
						&[],
						&[],
					),
					(
						&[
							("celt_sources.mk", "CELT_SOURCES_SSE4_1"),
							("silk_sources.mk", "SILK_SOURCES_SSE4_1"),
						],
						&["-msse4.1"],
						// MSVC compiles any intrinsic on x86-64 without a flag.
						&[],
					),
					(
						&[
							("celt_sources.mk", "CELT_SOURCES_AVX2"),
							("silk_sources.mk", "SILK_SOURCES_AVX2"),
							("silk_sources.mk", "SILK_SOURCES_FLOAT_AVX2"),
						],
						&["-mavx", "-mfma", "-mavx2"],
						&["/arch:AVX2"],
					),
				]
			}
			"aarch64" => {
				for name in [
					"OPUS_HAVE_RTCD",
					"OPUS_ARM_MAY_HAVE_NEON_INTR",
					"OPUS_ARM_PRESUME_NEON_INTR",
					"OPUS_ARM_MAY_HAVE_AARCH64_NEON_INTR",
					"OPUS_ARM_PRESUME_AARCH64_NEON_INTR",
					"OPUS_ARM_MAY_HAVE_DOTPROD",
				] {
					build.define(name, "1");
				}
				&[(
					&[
						("celt_sources.mk", "CELT_SOURCES_ARM_RTCD"),
						("silk_sources.mk", "SILK_SOURCES_ARM_RTCD"),
						("celt_sources.mk", "CELT_SOURCES_ARM_NEON_INTR"),
						("silk_sources.mk", "SILK_SOURCES_ARM_NEON_INTR"),
					],
					&[],
					&[],
				)]
			}
			arch => unreachable!("has_simd excludes {arch}"),
		}
	}

	/// Build the single C file `source` into a program of the same name under `out`.
	fn program(&self, source: &Path, out: &Path, manifest: &Path) -> PathBuf {
		let mut build = self.build(&out.join("obj"), true);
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
