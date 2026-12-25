# [S] Drop kodecs-nvenc's 104 generated bindgen layout tests

## Goal

Remove all 104 generated `bindgen_test_layout_*` runtime `#[test]` functions (12,906 LoC, 42.5% of the crate) from `kodecs-nvenc/src/sys/linux_sys/` by passing `--no-layout-tests` in `bindgen.sh`, eliminating Miri, clippy, and swole batch overhead without changing any binding type or handwritten FFI test.

Non-goals: upgrading `kodecs-nvenc` from bindgen 0.65.1 to 0.72, changing NVENC/NVDEC SDK headers, or removing `kodecs-nvenc/src/sys/test.rs` or any of the 75 handwritten unit/mock/GPU tests.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` test-pruning audit):

- ✅ Add `--no-layout-tests` to `kodecs-nvenc/src/sys/linux_sys/bindgen.sh` and delete all 104 `bindgen_test_layout_*` functions for a minimal 12,906 LoC deletion (rejected: upgrading `bindgen.sh` to bindgen 0.72 `const _: () =` layout assertions with a full reformat diff; keeping the 104 runtime layout tests).

Implementation:

1. In `kodecs-nvenc/src/sys/linux_sys/bindgen.sh`:
   - Add `--no-layout-tests` to `common=(...)`.
   - Delete the final `sed` line that injected `#[cfg(target_os = "linux")]` above generated `#[test]` attributes (lines 111–112).
2. Regenerate via `bindgen.sh` (or strip the exact generated `#[cfg(target_os = "linux")] #[test] fn bindgen_test_layout_*` items and verify `bindgen.sh` produces zero semantic diff):
   - `kodecs-nvenc/src/sys/linux_sys/nvEncodeAPI.rs` (lines 1199–7416: 55 tests, 6,218 LoC)
   - `kodecs-nvenc/src/sys/linux_sys/cuviddec.rs` (lines 629–6003: 29 tests, 5,375 LoC)
   - `kodecs-nvenc/src/sys/linux_sys/nvcuvid.rs` (lines 240–1552: 20 tests, 1,313 LoC)
3. Keep `kodecs-nvenc/src/sys/test.rs` and all 75 handwritten tests (including protected `"good tests"` `decode::test::an_unsupported_format_is_refused_until_it_changes`, `decode::pool::test::an_idle_decoder_serves_only_its_kind`, `encode::test::a_lost_picture_retires_its_input`, `tests/nvdec.rs::*`, and `tests/nvenc.rs::*`).
4. Verify with `nix develop --command just ci` and `nix develop --command just miri` (checking `kodecs-nvenc`), confirming zero layout-test batches remain and reporting before/after LoC and Miri time in PR `## Validation`.

## Related

- [Gate FFI crate changes on path-scoped Miri in quest.toml](/quest/m1/ffi-miri-gate.md) - speeds up `miri-nvenc`
