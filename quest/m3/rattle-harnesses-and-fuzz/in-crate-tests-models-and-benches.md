# [M] Migrate remaining in-crate Rust tests, klaw models, benchmarks, and examples to native Rattle

## Goal

Migrate all remaining in-crate Rust unit/integration tests (`*/tests/*.rs`,
`*/src/**/test*.rs`), Rust `klaw` exhaustive state-machine models
(`kodecs-h264/src/dpb/test/model.rs`, `kodecs-mpegts/src/model/*`,
`kodecs-rtmp/src/*/test/history*.rs`, `kodecs-srt/src/**/model.rs`,
`kodecs-pipewire/src/buffer/lease/model.rs`, `kodecs-nvenc/src/*/model.rs`),
`swole` benchmarks (`*/benches/*.rs`), and runnable examples
(`*/examples/*.rs`) into native Rattle `#[test]`, native-Rattle `klaw` models,
and `snek bench --swole` — completing the elimination of hand-written Rust from
`moq-dev/kodecs` while keeping `just rattle-package` offline Rust consumer
smoke verification for crates.io releases.

Non-goals: dropping exhaustive `klaw` state-machine verification, OOM
failing-allocator tests, or `BENCHMARKS.md` regression gates; dropping offline
crates.io Rust consumer tests inside `just rattle-package`.

## Plan

1. **Migrate in-crate tests and examples to native Rattle `#[test]` / `.rt` examples**:
   - Port unit, integration, OOM-allocator, and interop tests across the 13
     pure crates and 9 hardware crates (with offline mock drivers in `.rt`) to
     native Rattle tests executed by `snek test --native` (and `snek prove --tests`
     for proof-verified pure suites).
   - Port `examples/*.rs` (`roundtrip`, `pipeline`, `record`) to `.rt`
     (keeping minimal generated Rust doctest/README smoke verification for
     crates.io consumers).
2. **Migrate `klaw` exhaustive models and `swole` benchmarks**:
   - Port all Rust `klaw` history/state models to native-Rattle `klaw` (or
     Rattle proof/model theorems where formally provable in AnTT).
   - Port all `*/benches/*.rs` benchmarks to native Rattle `snek bench --swole`
     and update `just/nightly.just` and `BENCHMARKS.md` scripts.
3. **Verification**:
   - Verify zero remaining hand-written `src/*.rs`, `tests/*.rs`, `benches/*.rs`,
     or `examples/*.rs` outside generated/materialized crates.io verification
     fixtures.
   - Run `nix develop --command just ci`, dual-backend `snek test` (verifying
     **both** `mir2llvm` native AND shipped `mir2rs` generated Rust across
     SSE2/AVX2/NEON/`wasm32 +simd128`, 32-bit `armv7`, and Miri),
     `just rattle-package` (offline crates.io Rust verification), `just interop`,
     and `just bench`.

## Hosts

- linux - run full dual-backend Rattle test/model/bench/Miri suites, `just interop`, `just rattle-package`, and `just ci`.

## Required

- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires pure-crate Rust shells first
- [linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md) - retires ALSA/V4L Rust shells before deleting their Rust tests
- [linux-pipewire-driver](/quest/m3/hw-rattle-drivers/linux-pipewire-driver.md) - retires PipeWire Rust shell before deleting its Rust tests/models
- [linux-vaapi-driver](/quest/m3/hw-rattle-drivers/linux-vaapi-driver.md) - retires VA-API Rust shell before deleting its Rust tests
- [linux-nvenc-driver](/quest/m3/hw-rattle-drivers/linux-nvenc-driver.md) - retires NVENC Rust shell before deleting its Rust tests/models
- [vkvideo-driver](/quest/m3/hw-rattle-drivers/vkvideo-driver.md) - retires Vulkan Video Rust shell before deleting its Rust tests
- [mediacodec-driver](/quest/m3/hw-rattle-drivers/mediacodec-driver.md) - retires MediaCodec Rust shell before deleting its Rust tests
- [videotoolbox-driver](/quest/m3/hw-rattle-drivers/videotoolbox-driver.md) - retires VideoToolbox Rust shell before deleting its Rust tests
- [mediafoundation-driver](/quest/m3/hw-rattle-drivers/mediafoundation-driver.md) - retires MediaFoundation Rust shell before deleting its Rust tests
- [fuzz-targets-to-snek-fuzz](/quest/m3/rattle-harnesses-and-fuzz/fuzz-targets-to-snek-fuzz.md) - retires Rust fuzz drivers
- [rbsp-aac-aec-opus-harnesses](/quest/m3/rattle-harnesses-and-fuzz/rbsp-aac-aec-opus-harnesses.md) - retires audio/RBSP Rust harnesses
- [h264-h265-harness-and-reference](/quest/m3/rattle-harnesses-and-fuzz/h264-h265-harness-and-reference.md) - retires H.264/H.265 Rust harnesses

## Waiting

- kixel-ai/snek: [kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935) (dual-backend `mir2llvm` + `mir2rs` `#[test]`/Miri/SIMD parity runner and `snek bench --swole`) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 935 -R kixel-ai/snek --json state` and `snek.toml`
