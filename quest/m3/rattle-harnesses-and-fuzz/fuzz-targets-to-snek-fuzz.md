# [M] Migrate all 66+ cargo-fuzz targets across kodecs to native Rattle snek fuzz

## Goal

Replace all 66+ Rust `cargo-fuzz` libFuzzer targets (`*/fuzz/fuzz_targets/*.rs`)
and in-crate Rust fuzz drivers (`*/src/fuzz.rs`, `*/src/fuzz/*.rs`, totaling
~7 kLoC across all 13 pure crates, 9 hardware crates, and reference/opus
harnesses) with native Rattle fuzz targets driven by `snek fuzz` (`mir2llvm` +
`-fsanitize=fuzzer,address,undefined`), preserving every regression corpus in
`*/fuzz/regressions/` and retiring `cargo-fuzz` and the nightly Rust fuzz
toolchain (`devShells.fuzz`).

Non-goals: deleting any regression seed or reducing fuzz target coverage;
weakening sanitizer (ASan/UBSan) or differential fuzzing against FFmpeg/OpenH264/
libopus.

## Plan

1. **Port fuzz harnesses into `.rt` modules across pure, hardware, and reference crates**:
   - Port pure-crate fuzz drivers (`kodecs-aac`, `kodecs-aec`, `kodecs-flv`,
     `kodecs-h264`, `kodecs-h265`, `kodecs-mp4`, `kodecs-mpegts`, `kodecs-rtmp`,
     `kodecs-rtsp`, `kodecs-srt`, `kodecs-webrtc`, `kodecs-yuv`) and reference
     differential fuzzers (`kodecs-h264-reference`, `kodecs-opus-harness`) into
     native `.rt` fuzz entry points.
   - Port hardware mock-driver fuzz targets (`kodecs-alsa`, `kodecs-pipewire`,
     `kodecs-v4l`, `kodecs-vaapi`, `kodecs-nvenc`, `kodecs-vkvideo`,
     `kodecs-mediacodec`, `kodecs-mediafoundation`, `kodecs-videotoolbox`) into
     native `.rt` fuzz entry points as their `m2`/`m3` Rattle cores land.
2. **Switch `just/fuzz.just`, CI fuzz matrix, and regression replay to `snek fuzz` (with `mir2rs` replay parity)**:
   - Replay 100% of existing `*/fuzz/regressions/` corpora through both
     `snek fuzz` (`mir2llvm` + ASan/UBSan) AND `mir2rs`-generated Rust parity
     replay (so regressions still catch `mir2rs` lowering bugs on shipped
     crates.io output).
   - Delete `*/fuzz/Cargo.toml`, `*/fuzz/fuzz_targets/*.rs`, and `*/src/fuzz*.rs`
     only after the corresponding crate's Rust shell has been retired, and
     remove `pkgs.cargo-fuzz` and the nightly fuzz toolchain from `flake.nix`
     (`devShells.fuzz`), updating `.github/workflows/fuzz.yml` and
     `just/invariants.py`.
3. **Verification**:
   - Run `just fuzz` smoke runs + full regression corpus replay across all 66+
     targets via `snek fuzz` and `mir2rs` replay, plus `nix develop --command just ci`.

## Hosts

- linux - run `snek fuzz` regression replay, `mir2rs` corpus parity, and ASan/UBSan smoke runs across all targets, plus `just ci`.

## Required

- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires pure-crate Rust shells before deleting their Rust fuzz targets
- [linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md) - retires ALSA/V4L Rust shells before deleting their Rust fuzz targets
- [linux-pipewire-driver](/quest/m3/hw-rattle-drivers/linux-pipewire-driver.md) - retires PipeWire Rust shell before deleting `spa_pod` Rust fuzz target
- [linux-vaapi-driver](/quest/m3/hw-rattle-drivers/linux-vaapi-driver.md) - retires VA-API Rust shell before deleting its Rust fuzz targets
- [linux-nvenc-driver](/quest/m3/hw-rattle-drivers/linux-nvenc-driver.md) - retires NVENC Rust shell before deleting its Rust fuzz targets
- [vkvideo-driver](/quest/m3/hw-rattle-drivers/vkvideo-driver.md) - retires Vulkan Video Rust shell before deleting its Rust fuzz target
- [mediacodec-driver](/quest/m3/hw-rattle-drivers/mediacodec-driver.md) - retires MediaCodec Rust shell before deleting its Rust fuzz target
- [videotoolbox-driver](/quest/m3/hw-rattle-drivers/videotoolbox-driver.md) - retires VideoToolbox Rust shell before deleting its Rust fuzz target
- [mediafoundation-driver](/quest/m3/hw-rattle-drivers/mediafoundation-driver.md) - retires MediaFoundation Rust shell before deleting its Rust fuzz target

## Waiting

- kixel-ai/snek: [kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935) (`snek fuzz` native Rattle libFuzzer driver via `mir2llvm` + `-fsanitize=fuzzer,address,undefined` and `mir2rs` corpus replay) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 935 -R kixel-ai/snek --json state` and `snek.toml`
