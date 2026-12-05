//! Binds x264 and libvmaf, which the `.#reference` shell puts on pkg-config's path, and links
//! them dynamically.

use std::path::PathBuf;

fn main() {
	// x264's API changes with its build number, which names the symbols the bindings call.
	let x264 = pkg_config::Config::new()
		.atleast_version("0.165")
		.probe("x264")
		.expect("x264 not found: run inside `nix develop .#reference`");
	let vmaf = pkg_config::Config::new()
		.atleast_version("3.0.0")
		.probe("libvmaf")
		.expect("libvmaf not found: run inside `nix develop .#reference`");

	let includes = x264.include_paths.iter().chain(&vmaf.include_paths);
	let bindings = bindgen::Builder::default()
		.header_contents(
			"wrapper.h",
			"#include <stdint.h>\n#include <x264.h>\n#include <libvmaf/libvmaf.h>\n",
		)
		.clang_args(includes.map(|path| format!("-I{}", path.display())))
		.allowlist_function("x264_.*|vmaf_.*")
		.allowlist_type("x264_.*|Vmaf.*")
		.allowlist_var("X264_.*|VMAF_.*")
		.parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
		.generate()
		.expect("binding x264 and libvmaf");
	let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
	bindings
		.write_to_file(out.join("bindings.rs"))
		.expect("writing the bindings");
}
