//! Binds FFmpeg, x264, and libvmaf, which the `.#reference` shell puts on pkg-config's path, and links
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

	let codec =
		pkg_config::probe_library("libavcodec").expect("libavcodec not found: run inside `nix develop .#reference`");
	let util =
		pkg_config::probe_library("libavutil").expect("libavutil not found: run inside `nix develop .#reference`");
	let includes = [x264, vmaf, codec, util].into_iter().flat_map(|lib| lib.include_paths);
	let bindings = bindgen::Builder::default()
		.header_contents(
			"wrapper.h",
			// Have clang evaluate FFmpeg's cast and function-like macros for the target.
			"#include <stdint.h>
			 #include <errno.h>
			 #include <x264.h>
			 #include <libvmaf/libvmaf.h>
			 #include <libavcodec/avcodec.h>
			 #include <libavutil/pixdesc.h>
			 #include <libavutil/log.h>
			 #include <libavutil/error.h>
			 static const int AVERROR_AGAIN = AVERROR(EAGAIN);
			 static const int AVERROR_END = AVERROR_EOF;
			 static const int64_t AV_NO_PTS = AV_NOPTS_VALUE;",
		)
		.clang_args(includes.map(|path| format!("-I{}", path.display())))
		.allowlist_function("x264_.*|vmaf_.*")
		.allowlist_type("x264_.*|Vmaf.*")
		.allowlist_var("X264_.*|VMAF_.*")
		.allowlist_function("avcodec_(find_decoder|alloc_context3|free_context|open2|send_packet|receive_frame)")
		.allowlist_function("av_(packet_alloc|packet_free|new_packet|frame_alloc|frame_free|strerror)")
		.allowlist_function(
			"av_(parser_init|parser_parse2|parser_close|pix_fmt_desc_next|pix_fmt_desc_get_id|log_set_callback)",
		)
		.allowlist_type("AVPixelFormat|AVPictureType")
		.allowlist_var("AVERROR_(AGAIN|END)|AV_NO_PTS|AV_ERROR_MAX_STRING_SIZE|AV_LOG_WARNING")
		.allowlist_var("AV_CODEC_FLAG_UNALIGNED|AV_EF_.*|AV_FRAME_FLAG_CORRUPT|AV_INPUT_BUFFER_PADDING_SIZE")
		.allowlist_var("FF_COMPLIANCE_STRICT|PARSER_FLAG_COMPLETE_FRAMES")
		.parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
		.generate()
		.expect("binding FFmpeg, x264, and libvmaf");
	let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
	bindings
		.write_to_file(out.join("bindings.rs"))
		.expect("writing the bindings");
}
