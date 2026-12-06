# [S] Compile kodecs-h264-reference in Linux merge queue checks

## Goal

Compile `kodecs-h264-reference`'s tests and benches during Linux `just check`
without building uncached OpenH264, so harness or codec API mismatches fail in
the merge queue instead of breaking Nightly. Non-goal: running reference tests
in the merge queue or compiling `kodecs-h264-reference` on Windows.

## Plan

Culprit PRs: [#141](https://github.com/moq-dev/kodecs/pull/141) and
[#143](https://github.com/moq-dev/kodecs/pull/143) landed an incompatible
`in_baseline` -> `in_main` rename because `just ci` excludes
`kodecs-h264-reference`.

- `kodecs-h264-reference` loads OpenH264 at runtime via `libloading`
  (`openh264-sys2` `features = ["libloading"]`, `src/openh264.rs`); its
  `build.rs` only needs `ffmpeg-headless`, `x264`, `libvmaf`, `pkg-config`, and
  `rustPlatform.bindgenHook`, all cached on `cache.nixos.org`.
- Split a cached compile-only dev shell in `flake.nix` (for example
  `.#reference-build`, shared as the base of `.#reference` without the
  `KODECS_OPENH264` derivation) so entering it never builds OpenH264 from
  source.
- Invoke `cargo clippy -p kodecs-h264-reference --all-targets --all-features
  --locked -- -D warnings` from `just check` on Linux (skipping off Linux,
  matching `just verify`, since Windows Nightly runs `just ci` without Nix or
  native FFmpeg/x264/libvmaf), going through `nix develop .#reference-build`
  when those C libraries are not already on `PKG_CONFIG_PATH`.
- Verify `nix develop --command just ci` passes cleanly with `mbx` caching and
  that an intentional import break in `kodecs-h264-reference/tests/encode.rs`
  fails `just ci`.

## Hosts

- linux - the `just check` compile step and merge queue gate run on Linux

## Closes

- [#153](https://github.com/moq-dev/kodecs/issues/153)
