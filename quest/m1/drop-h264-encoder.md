# [M] Remove kodecs-h264 encoder and trim reference harness to decoder-only

## Goal

Delete `kodecs-h264`'s software encoder (`src/encode/` and its public
`Encoder`/`encode` API) and trim `kodecs-h264-harness`,
`kodecs-h264-reference`, `flake.nix`, `justfile`, and `inputs.txt` to
decoder-only (syntax parsing/writing + High-profile decoding, benchmarked
against OpenH264 and FFmpeg without x264 or libvmaf, while keeping the
camera/screen clip sources used to regenerate the decoder benchmark clips).

## Plan

Settled (2026-12-10, `/quest-plan` scope audit):

- ✅ Keep `kodecs-h264` syntax, High-profile decoder, and decoder speed
  optimizations (`decoder/speed.md`, PR [#202](https://github.com/moq-dev/kodecs/pull/202)),
  and drop the software encoder and its `m2`/`m3` roadmaps (rejected: freezing
  the decoder without speed work; syntax-only; keeping the `m2` real-time
  encoder; keeping `m3` offline VOD). Hardware encoders and OpenH264 cover
  live encoding, and competing with x264 is a multi-year product of its own.
- Close superseded open PR [#203](https://github.com/moq-dev/kodecs/pull/203)
  (`feat(kodecs-h264): encode P frames`) once this scope cut lands.

Implementation:

- **Remove `kodecs-h264` encoder**:
  - Delete `kodecs-h264/src/encode/` and remove `pub mod encode` / `pub use encode::Encoder`
    from `kodecs-h264/src/lib.rs` (breaking 0.x change; add a `MIGRATE.md` note
    and update `kodecs-h264/Cargo.toml` description, `kodecs-h264/README.md`,
    and root `README.md`).
  - Keep `syntax::write` (`Sps::write`, `Pps::write`, `SliceHeader::write`) —
    `kodecs-vaapi` uses it for H.264 hardware encoding.
- **Trim `kodecs-h264-harness` to decoder-only**:
  - Delete encoder-only modules (`src/encode.rs`, `src/metrics.rs`,
    `src/source.rs`) and their exports/tests; keep `conformance`, `clip`,
    `kodecs` (decoder), `scope`, and `split`.
- **Trim `kodecs-h264-reference`, `flake.nix`, `justfile`, and `inputs.txt`**:
  - Remove `x264`, `libvmaf`, `openh264/encoder.rs`, `src/lineup.rs`,
    `benches/encode.rs`, `tests/encode.rs`, `examples/compression.rs`, and the
    `encode-bench` feature from `kodecs-h264-reference`. With `x264` and
    `libvmaf` gone, also remove `kodecs-h264-reference/build.rs`, `src/sys.rs`,
    and its direct `bindgen`/`pkg-config` `[build-dependencies]` (FFmpeg comes
    from `ffmpeg-next` and OpenH264 uses `libloading`). Keep the OpenH264 and
    FFmpeg reference decoders, decoder differential fuzzing, and decoder
    benchmarks.
  - Drop `pkgs.x264` and `pkgs.libvmaf` from `reference-build-shell` in
    `flake.nix` and remove `just compression` from `justfile`. If needed to
    avoid a single transitional failure on the first paired Nightly against a
    pre-removal baseline, add a one-time baseline skip guard in
    `.github/workflows/nightly.yml` (analogous to the `swole()` check) rather
    than keeping `x264`/`libvmaf` in `.#bench`.
  - Remove `source-slides` (encoder-only) from `inputs.txt` and
    `kodecs-h264-harness/clips/sources.sh`, while keeping `source-camera`,
    `source-screen`, `clips/encode.sh`, and `devShells.clips` so the decoder
    benchmark clips remain reproducible (`just fetch-decoders` and
    `just fetch-bench` already skip `source-*`, so keeping those two entries
    adds no CI or fetch cost).
- Validate with `just ci` and `just reference`.

## Related

- [H.265 decouple and bounds](/quest/m1/kodecs-h265-decouple-and-bounds.md) - gates `kodecs-h264`'s `decode` module behind a Cargo feature (`default = ["decode"]`)
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - shards Nightly's active decoder, Opus, and RTMP benchmark suite

## Closes

- [#150](https://github.com/moq-dev/kodecs/issues/150)
