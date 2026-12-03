# [M] Allowlist checked-in bindgen bindings in kodecs-vaapi

## Goal

Shrink the checked-in bindgen bindings in `kodecs-vaapi/src/bindings/libva.rs` (22.4k lines, only 24.4% of 1,556 pub items used) by regenerating it with explicit `bindgen` `--allowlist-*` filters covering only the symbols `kodecs-vaapi` uses and its 12 explicit `pub use bindings::{...}` re-exports in `kodecs-vaapi/src/lib.rs`, keeping runtime `dlopen`, requiring no libva SDK headers at build time, and preserving `kodecs-vaapi`'s public API unchanged.

Keep runtime loading, the public re-exports, and both pointer-width layouts.

## Plan

- **`kodecs-vaapi`**: `mod bindings` is private in `kodecs-vaapi/src/lib.rs` with only 12 explicit `pub use bindings::{...}` items, so allowlisting `libva.rs` is non-breaking. Add explicit `--allowlist-function`, `--allowlist-type`, and `--allowlist-var` flags in `kodecs-vaapi/bindgen.sh` matching every symbol used by `kodecs-vaapi` and those 12 public re-exports, regenerate `kodecs-vaapi/src/bindings/libva.rs`, and preserve the existing 32/64-bit VPP struct layout handling and `dlopen` `Va` struct.
- Compare the public API and generated line counts before and after. Run `just ci` and the crate hardware tests on a VA-API host.
