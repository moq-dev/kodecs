# [M] Strip dead libva bitfield/doc bloat and delete private buffer wrappers in kodecs-vaapi

## Goal

Cut ~13k LoC of dead generated FFI code and private single-caller boilerplate from `kodecs-vaapi` with zero public API change: pass `--no-doc-comments` and strip uncalled bitfield getter/setter methods (including all 440 unused `*_raw` methods) from `src/bindings/libva.rs` while preserving `#288` x86_64 layout assertions, and delete the private `cros-libva` `buffer/{h264,hevc,enc_misc,proc_pipeline}` wrapper structs in favor of direct `Box<bindings::VA*>` construction matching `buffer/av1.rs`.

Non-goals: changing `kodecs-vaapi`'s public API (owned by [kodecs-vaapi-picture-spike](/quest/m2/kodecs-vaapi-picture-spike.md)), replacing the H.264 DPB ([h264-shared-dpb-and-poc](/quest/m2/h264-shared-dpb-and-poc.md)), or changing Intel iHD H.265 QP behavior ([vaapi-intel-h265-qp-keyframe](/quest/m1/vaapi-intel-h265-qp-keyframe.md)).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit):

- ✅ Add `--no-doc-comments` + strip uncalled bitfield methods in `kodecs-vaapi/bindgen.sh` (keeping `#288` `const _: ()` x86_64 layout assertions) AND delete the private single-caller `buffer/{h264,hevc,enc_misc,proc_pipeline}.rs` wrappers (rejected: leaving `libva.rs`'s 12.6k LoC of bitfield impls untouched; dropping the cleanup).

Changes:

1. **Delete private `buffer/` single-caller wrappers** (`kodecs-vaapi/src/buffer.rs`, `src/buffer/{h264,hevc,enc_misc,proc_pipeline}.rs`, ~1,400 LoC):
   - `mod buffer;` is crate-private. Delete `va_bitfield_wrapper!`, `clippy::too_many_arguments` (`buffer.rs:6`), dead `HevcEncVuiFields` (`buffer/hevc.rs:343`, zero callers), and the 17-to-35-argument wrapper constructors in `buffer/{h264,hevc,enc_misc,proc_pipeline}.rs`.
   - Follow `buffer/av1.rs` (10 lines): construct `Box<bindings::VA*>` directly with `..Default::default()` at each call site in `decode.rs`, `decode/h265.rs`, `encode.rs`, `encode/h265.rs`, and `vpp.rs`, keeping `Buffer` + `BufferType` thin and keeping `MiscEncParamBuffer<T>` (repr(C) header + payload) only as an internal helper.
   - Delete redundant wrapper-only tests in `src/buffer/test.rs` and `src/buffer/proc_pipeline/test.rs` while keeping `Buffer` creation/mapping/size-guard tests.
2. **Strip dead doc comments and uncalled bitfield methods in `bindgen.sh`** (`kodecs-vaapi/bindgen.sh`, `src/bindings/libva.rs`, ~11–12k LoC):
   - Add `--no-doc-comments` to `bindgen.sh:80-95` (removing 738 lines of C doxygen comments, matching `kodecs-alsa`, `kodecs-pipewire`, and `kodecs-v4l`).
   - Post-filter `bindgen`'s generated `impl` blocks in `bindgen.sh` (deterministically, right next to the existing layout-assertion and `AsFilename` transforms) to drop all unused bitfield methods — notably all 440 `*_raw` raw-pointer methods (0 callers) and the ~700 uncalled `get_*`/`set_*` methods — retaining only `new_bitfield_*` / getters / setters actually referenced by `kodecs-vaapi/src/` (or packing bitfields via explicit masks/helpers where cleaner), so regenerating with `./bindgen.sh` reproduces the trimmed `libva.rs` automatically.
   - Preserve every `#288` `#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))] const _: ()` layout assertion block.
3. **Verify**:
   - Run `nix develop --command just ci`, `just miri`, and `just vaapi` on Intel/AMD hardware (noting any host GPU gap in the PR).
   - Report before/after LoC for `libva.rs` and `src/buffer/`, plus `just test kodecs-vaapi` compile/test timings.

## Hosts

- linux - `kodecs-vaapi` is Linux-only (`just miri` and `just vaapi`)

## Related

- [Spike: Unify kodecs-vaapi around lazy Picture handles and a narrow high-level API](/quest/m2/kodecs-vaapi-picture-spike.md) - public API cleanup; independent of private `buffer/` and `libva.rs` trimming
- [Unify H.264 DPB and POC across kodecs-h264, kodecs-vaapi, and kodecs-mpegts](/quest/m2/h264-shared-dpb-and-poc.md) - complementary `kodecs-vaapi` H.264 deletion
