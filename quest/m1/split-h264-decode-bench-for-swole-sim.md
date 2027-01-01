# [S] Split pure-Rust H.264 clip decode benches into kodecs-h264-harness for swole sim

## Goal

Move the pure-Rust whole-clip H.264 decode benchmarks (`kodecs`, `kodecs_packets`)
out of `kodecs-h264-reference/benches/decode.rs` into a new
`kodecs-h264-harness/benches/decode.rs` target—sharing clip-list and latency
measurement logic cleanly without leaking C or `swole` library dependencies—so
`swole sim` and `swole inspect` count them deterministically while keeping
`ffmpeg`/`openh264` comparisons in `kodecs-h264-reference` and keeping
`scripts/bench-report.sh`, `just test`, and Nightly benchmarks intact, closing
[#1000](https://github.com/moq-dev/kodecs/issues/1000).

Non-goals: moving `kodecs-h264-reference/benches/encode.rs` (`encode-bench`) or
`kodecs-h264-reference/benches/h265_decode.rs` (`h265-bench`); `dlopen`-ing
FFmpeg, x264, or libvmaf in `kodecs-h264-reference`; adding `swole` to
`kodecs-h264-harness`'s `[dependencies]` or to `kodecs-h264` itself; or
emulating `libnuma` in SwoleSim.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-import` triage of
[#1000](https://github.com/moq-dev/kodecs/issues/1000)):

- ✅ **Home crate: `kodecs-h264-harness`, not `kodecs-h264`**: `kodecs-h264` is
  a zero-dep published crate with no `swole`, `benches/`, or clip/zip loader;
  `kodecs-h264-harness` already holds `clip`, `Kodecs`, `Packet`,
  `access_units`, `Decoder`, `swole = "0.3.0"` in `[dev-dependencies]`, and
  `benches/{kernels,parser}.rs` with zero C/FFmpeg/`libnuma` deps (rejected:
  polluting `kodecs-h264` with benchmark or clip-loading deps).
- ✅ **Move, do not duplicate `kodecs` and `kodecs_packets`**: Nightly
  `bench-plan` runs `swole list -- --workspace --benches --locked`
  (`.github/workflows/nightly.yml:555`); duplicating 46 clips × 2 benches = 92
  slow decodes would double Nightly CI cost and risk drift between crates
  (rejected: keeping copies in both crates).
- ✅ **Share pure-Rust clip-list and `Latency` accumulator in
  `kodecs-h264-harness/src/` while keeping `swole` in `[dev-dependencies]`
  only**: return `(mean_ns, max_ns, delay_units_max, pictures)` plus the 6
  conformance stream names and clip loader so both
  `kodecs-h264-harness/benches/decode.rs` and
  `kodecs-h264-reference/benches/decode.rs` stay lockstep without pulling
  `swole` into downstream hardware crates (`kodecs-nvenc`, `kodecs-vaapi`,
  `kodecs-videotoolbox`) that depend on `kodecs-h264-harness` (rejected: adding
  `swole` to `kodecs-h264-harness`'s `[dependencies]` or duplicating the
  helper).
- ✅ **Keep `encode.rs` and `h265_decode.rs` out of scope**: both are opt-in
  feature-gated benches with different dependencies and can be tracked
  separately if needed (rejected: `dlopen` rewrite of `kodecs-h264-reference`
  or emulating `libnuma` in SwoleSim; rejected: `[XS]` inline fix).

1. **Extract pure-Rust clip-list and `Latency` helpers into
   `kodecs-h264-harness/src/`**:
   - Move the 6 conformance stream names (`CONFORMANCE`), `clips()`, `Clip`,
     `load()`, `units()`, `PACKET`, and the pure-Rust `Latency` accumulator
     (`kodecs-h264-reference/benches/decode.rs:30-120`) into a new or existing
     module under `kodecs-h264-harness/src/` that returns
     `(mean_ns, max_ns, delay_units_max, pictures)` without touching `swole`.
   - Keep `swole` strictly in `[dev-dependencies]` of
     `kodecs-h264-harness/Cargo.toml:22` so downstream hardware crates
     (`kodecs-nvenc`, `kodecs-vaapi`, `kodecs-videotoolbox`) do not inherit it.
   - Document all public items to satisfy `#![warn(missing_docs)]` at
     `kodecs-h264-harness/src/lib.rs:1` (and update the crate doc comment at
     `kodecs-h264-harness/src/lib.rs:13-17`).
2. **Add `kodecs-h264-harness/benches/decode.rs` and slim
   `kodecs-h264-reference/benches/decode.rs`**:
   - Register `[[bench]] name = "decode" harness = false` in
     `kodecs-h264-harness/Cargo.toml`.
   - Move `kodecs` and `kodecs_packets`
     (`kodecs-h264-reference/benches/decode.rs:122-140`) plus their
     `LATENCY` / `LATENCY_MAX` / `DELAY_MAX` `swole::Counter` emissions into
     `kodecs-h264-harness/benches/decode.rs`, leaving `openh264` and `ffmpeg`
     (`kodecs-h264-reference/benches/decode.rs:142-150`) in
     `kodecs-h264-reference/benches/decode.rs`.
   - **Critical `just test` sandbox guard:** `kodecs-h264-harness` is in
     workspace `default-members` (`Cargo.toml:10-11,34-61`) and `just test`
     runs `swole test -- --package=kodecs-h264-harness --benches`
     (`just/gate.just:444-447`), where `fetch-tests` (`just/gate.just:89-101`)
     omits `inputs/h264-clips.txt` and `kodecs-h264-harness/src/inputs.rs:42-52`
     stages only `h264-*`. Therefore `kodecs-h264-harness/benches/decode.rs`
     **must** guard `swole::main()` behind `SWOLE_LIST` / `SWOLE_BENCH` /
     `--bench` (matching `kodecs-opus-harness/benches/opus.rs:269-279` and
     `kodecs-h264-reference/benches/decode.rs:152-163`).
3. **Update `scripts/bench-report.sh`**:
   - Update `scripts/bench-report.sh:57` to benchmark both
     `-p kodecs-h264-harness --bench decode` and
     `-p kodecs-h264-reference --bench decode` (verified via `swole list` so
     `kernels` and `parser` are not pulled into `h264-bench.json`).
   - Update `scripts/bench-report.sh:132-140` (`render_h264_timing`) to map
     `kodecs` and `kodecs_packets` keys to
     `kodecs-h264-harness/benches/decode.rs::...` while keeping `ffmpeg` and
     `openh264` mapped to `kodecs-h264-reference/benches/decode.rs::...`.
4. **Update Nightly watch list and documentation**:
   - Add the shared clip/latency helper file in `kodecs-h264-harness/src/` to
     `.github/workflows/nightly.yml:557-566`'s external-reference diff
     allowlist so paired runs still run `openh264` and `ffmpeg` when the shared
     helper changes (one-night added/removed key transition is safe per
     `.github/workflows/nightly.yml:679`).
   - Refresh benchmark target paths in `just/nightly.just:85`,
     `kodecs-h264-harness/README.md:26-37`,
     `kodecs-h264-reference/README.md:37-40`, `README.md:165`, and
     `inputs/h264-clips.txt:9`. Note that bare `just bench` will now include
     `kodecs-h264-harness/benches/decode.rs` via `default-members` (matching
     `kodecs-opus-harness/benches/opus.rs`), and `just bench` already runs
     `fetch-decoders` (`just/nightly.just:14,101`).
5. **Verification**:
   - Run a real `swole sim` invocation on
     `-p kodecs-h264-harness --bench decode` covering both `kodecs` and
     `kodecs_packets`, verifying `Instant::now()`, `swole::Counter`
     (`LATENCY`, `LATENCY_MAX`, `DELAY_MAX`), and
     `${XDG_CACHE_HOME:-~/.cache}/kodecs/` clip loading work cleanly under
     SwoleSim with repeatable instruction counts and zero `libnuma` link
     dependencies.
   - Run `swole list -- -p kodecs-h264-harness --bench decode` and
     `swole list -- -p kodecs-h264-reference --bench decode` to confirm exact
     target keys and no duplicate `kodecs`/`kodecs_packets` entries.
   - Run `nix develop --command just ci` (confirming `just test` sandbox passes
     without `inputs/h264-clips.txt`), `nix develop --command just reference`,
     and verify `scripts/bench-report.sh` against the split decode bench keys.

## Hosts

- linux - run `just ci`, `just reference`, and verify `scripts/bench-report.sh`.
- x86_64 - run `swole sim` on `-p kodecs-h264-harness --bench decode` (SwoleSim is x86-64 Linux only).

## Closes

- [#1000](https://github.com/moq-dev/kodecs/issues/1000)

## Related

- [h264-decode-and-slides-rc-regressions](/quest/m1/h264-decode-and-slides-rc-regressions.md) - `#937` H.264 decode optimization quest that immediately benefits from deterministic whole-clip `swole sim` / `swole inspect`
- [bump-swole-v0-5-0](/quest/m1/bump-swole-v0-5-0.md) - `#816` `Peak` vs `Counter` migration (`LATENCY_MAX`, `DELAY_MAX`) and `scripts/bench-report.sh` audit will span both `kodecs-h264-harness/benches/decode.rs` and `kodecs-h264-reference/benches/decode.rs`
- [kixel-ai/swole#622](https://github.com/kixel-ai/swole/issues/622) - upstream issue closed as out of scope for SwoleSim's frozen kernel-emulation boundary
