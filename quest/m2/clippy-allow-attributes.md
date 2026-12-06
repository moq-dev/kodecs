# [S] Enable clippy::allow_attributes workspace-wide

## Goal

Enable `clippy::allow_attributes = "warn"` in `[workspace.lints.clippy]` and
convert valid `#[allow]` attributes across the workspace to `#[expect]` (or
delete stale suppressions that no longer fire), keeping narrow
`#[expect(clippy::allow_attributes, reason = "...")]` or `cfg_attr` exceptions
only where `#[expect]` fails across platforms or tools. Non-goal: refactoring
bindgen output or Verus annotations.

## Plan

Matches `moq-dev/moq`'s `kio` crate and strengthens root `Cargo.toml`'s
existing `allow_attributes_without_reason = "warn"`. At triage (2026-12-06),
the workspace had 96 `allow(` sites vs 15 `expect(` sites.

- Add `allow_attributes = "warn"` under `[workspace.lints.clippy]` in root
  `Cargo.toml`.
- Convert handwritten `#[allow(...)]` sites to `#[expect(..., reason = "...")]`,
  deleting any suppression that triggers `unfulfilled_lint_expectations`.
- Handle genuinely un-expectable sites carefully so cross-platform (`linux`,
  `macos`, `windows`; `x86_64`, `aarch64`) and multi-tool (`cargo clippy`,
  `cargo doc`, `just reference`, `just verify`, `just kani`) runs never hit
  false `unfulfilled_lint_expectations`:
  - Bindgen / FFI modules (`kodecs-nvenc/src/sys/mod.rs`,
    `kodecs-vaapi/src/bindings.rs`, `kodecs-pipewire/src/lib.rs`,
    `kodecs-pipewire/src/spa/mod.rs`, `kodecs-alsa/src/lib.rs`,
    `kodecs-v4l/src/sys/mod.rs`, `kodecs-h264-reference/src/sys.rs`): keep
    `allow` with `#[expect(clippy::allow_attributes, reason = "bindgen output")]`.
  - Macros (`alsa_enum!` in `kodecs-alsa/src/lib.rs:40`): `dead_code` fires
    only on some invocations, so keep `allow` with an explicit
    `#[expect(clippy::allow_attributes, reason = "...")]`.
  - Tool-specific `rustdoc::*` lints (`kodecs-vaapi/src/lib.rs:12-18`): keep
    `allow` because `cargo clippy` never emits `rustdoc` lints, and pair it
    with `#[cfg_attr(not(target_os = "linux"), expect(clippy::allow_attributes,
    reason = "rustdoc lints do not fire under clippy"))]` so non-Linux
    `just ci` (such as Windows Nightly) does not fail on `allow_attributes`.
  - Arch/cfg-gated suppressions (e.g. `kodecs-opus/src/kernels.rs:9-12`
    `unsafe_code`, `kodecs-h264/src/decode/mc.rs`): gate with exact `cfg_attr`
    (such as `cfg_attr(target_arch = "x86_64", expect(unsafe_code, ...))`) so
    non-matching targets stay green.
- Verify with `just ci`, `just reference`, and cross-target `cargo clippy`
  checks (e.g. `--target aarch64-apple-darwin` or Windows/macOS checks if
  available) plus a negative check flipping one `#[expect]` to confirm
  `unfulfilled_lint_expectations` catches stale suppressions.

## Closes

- [#172](https://github.com/moq-dev/kodecs/issues/172)
