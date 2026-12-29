# [S] Add opurs, i16, and WASM baselines to kodecs-opus-harness

## Goal

Add `opurs` (`0.1.0`, both `opurs-simd` and `opurs-scalar`) and `i16`
encode/decode groups to unpublished `kodecs-opus-harness/benches/opus.rs`, and
add executable `wasm32` parity and timing scripts
(`kodecs-opus-harness/parity.sh` and `kodecs-opus-harness/wasm-bench.sh`,
modeled on `kodecs-aec-harness`), so every `opus-perf-parity` quest can
verify native (`aarch64` / `x86_64`) speed against `opurs-scalar`,
`opurs-simd`, and `libopus-1.6.1-simd` plus `wasm32 +simd128` bit-exactness
and speed mechanically.

Non-goals: adding `opurs` as a runtime dependency of `kodecs-opus` (which
stays zero-dependency) or as a non-dev dependency of `kodecs-opus-harness`;
changing `Implementation::CHECKED` or differential parity tests (which stay
exact against scalar C `libopus 1.6.1`); or modifying `BENCHMARKS.md` (owned
by [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md)).

## Plan

1. **Add dev-only `opurs` dependency (`opurs-simd` and `opurs-scalar`) in `kodecs-opus-harness`**:
   - Add `opurs = { version = "=0.1.0", features = ["__internals"] }` under
     `[dev-dependencies]` in `kodecs-opus-harness/Cargo.toml` (accepting that
     Cargo builds `[dev-dependencies]` for `kodecs-opus-harness` test/clippy
     targets when `kodecs-opus*` changes; `kodecs-opus` itself stays at zero
     dependencies and `kodecs-opus-harness` is `publish = false`).
   - Because Cargo unifies features across renamed copies of the same crate,
     enabling `opurs`'s `__internals` feature on pinned `=0.1.0` in this
     unpublished harness lets a single `just bench -- -p kodecs-opus-harness
     --bench opus` run emit **both** `opurs-simd` (default runtime-detected
     SIMD) and `opurs-scalar` (`opurs::internals::set_arch_cap(0)` during
     encoder/decoder setup, guarded by a `Mutex<()>` and restored to `-1`
     immediately after construction), on both `aarch64` and `x86_64`.
   - Keep `opurs`'s neural (`dnn`) and `qext` features off so both `opurs-simd`
     and `opurs-scalar` run the non-ML core apples-to-apples with
     `kodecs-opus`.
   - Ensure `opurs` is configured identically to `kodecs-opus` on every spec:
     sample rate, channels/layout (`opurs::Decoder` for mono/stereo,
     `opurs::multistream::Decoder` for `surround-5.1`), `Application`,
     `Bitrate`, `Signal` (`None` for `Auto`), `Dtx`, and complexity `9`
     (assert `encoder.complexity() == Complexity::try_from(9)?`).
2. **Add `i16` decode and encode benchmark groups in `kodecs-opus-harness/benches/opus.rs`**:
   - Today `benches/opus.rs` only benchmarks `f32` (`Decode::decode` /
     `Encode::encode`), which hid `kodecs-opus`'s `+0.240 ms/s` `i16` decode
     penalty (`1.61x–1.72x` vs `opurs`, `1.11x–1.21x` vs `libopus-1.6.1-simd`)
     caused by `soft_clip` + `pcm16` + `Output::write`.
   - Add `decode_i16` (`silk-wb`, `hybrid-fb`, `celt-fb-stereo`, `celt-10ms`,
     `surround-5.1`) and `encode_i16` (`silk-wb`, `hybrid-fb`,
     `celt-fb-stereo`, `celt-10ms`) benchmark groups comparing `kodecs-opus`,
     `opurs-simd`, `opurs-scalar`, `libopus-1.6.1`, and `libopus-1.6.1-simd`.
   - Keep `main()`'s guard so `just test`'s `cargo test --bench '*'` stays
     fast when Swole env vars and `--bench` are absent.
3. **Add executable `wasm32` timing script and ensure `wasm32` parity coverage for `kodecs-opus`**:
   - Note that unlike `kodecs-aec-harness`, `kodecs-opus-harness/build.rs`
     compiles C `libopus` into shared libraries and `kodecs-opus-harness`
     depends on `libloading`, which fails on `wasm32-unknown-unknown`. Gate
     the C build in `kodecs-opus-harness/build.rs` (`if env("CARGO_CFG_TARGET_ARCH") == "wasm32" { return; }`),
     move `libloading` and `opurs` under
     `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]` /
     `dev-dependencies`, and gate the `libopus`-dependent modules in
     `kodecs-opus-harness/src/lib.rs` on `#[cfg(not(target_arch = "wasm32"))]`
     so `cargo build -p kodecs-opus-harness --example ... --target
     wasm32-unknown-unknown` builds cleanly with pure-Rust `kodecs-opus`.
   - Model `kodecs-opus-harness/wasm-bench.sh` (`examples/wasm_bench.rs`) on
     `kodecs-aec-harness/wasm-bench.sh`: measure `wasm-opt -Oz` Brotli size
     and Node wall-clock encode/decode ms per second of audio for scalar and
     `+simd128` WASM builds.
   - Reuse and extend `kodecs-opus-harness/parity.sh` from
     [wasm-simd-and-size-gates](/quest/m1/wasm-simd-and-size-gates.md) if `m1`
     has already landed (ensuring it covers SILK, Hybrid, CELT, `f32`, and
     `i16` encode/decode across native, `wasm32 --cfg mir2rs_scalar`, and
     `wasm32 -C target-feature=+simd128`), or add it here (leaving
     `just/gate.just` wiring to `wasm-simd-and-size-gates.md`) if this quest
     runs first.
4. **Verify**:
   - Run `nix develop --command just ci` (confirming `cargo-shear`,
     `cargo-sort`, clippy, tests, and `kodecs-opus-harness` compile cleanly).
   - Run gated `just bench -- -p kodecs-opus-harness --bench opus` (spot-check
     `celt-fb-stereo`, `silk-wb`, `decode_i16`) on Linux (`aarch64` or
     `x86_64`) verifying zero errors and both `opurs-simd` and `opurs-scalar`
     rows.
   - Run `kodecs-opus-harness/parity.sh` and
     `nix develop .#bench --command ./kodecs-opus-harness/wasm-bench.sh` and
     record the baseline numbers in the PR summary.

## Hosts

- linux - run `just ci`, gated `just bench -- -p kodecs-opus-harness --bench opus`, and WASM parity/bench scripts.

## Related

- [wasm-simd-and-size-gates](/quest/m1/wasm-simd-and-size-gates.md) - owns wiring `kodecs-opus-harness/parity.sh` into `just/gate.just`
- [decode-and-i16-fast-paths](/quest/m2/opus-perf-parity/decode-and-i16-fast-paths.md)
- [celt-rotation-fft-and-pvq](/quest/m2/opus-perf-parity/celt-rotation-fft-and-pvq.md)
- [silk-encode-dsp-and-nsq](/quest/m2/opus-perf-parity/silk-encode-dsp-and-nsq.md)
- [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md)
