# [L] Unify H.264 DPB and POC across kodecs-h264, kodecs-vaapi, and kodecs-mpegts

## Goal

Export a generic, Verus-verified `Dpb<T>` and shared `PocTracker` from `kodecs-h264` under `default-features = false`, then delete the duplicated H.264 DPB, POC, MMCO, and reference-list-modification code in `kodecs-vaapi` (`codec/h264/*` + `decode.rs`, ~1,850 LoC) and `kodecs-mpegts` (`video/timing.rs` `AvcPoc`, ~110 LoC), ensuring both downstream crates depend on `kodecs-h264` with `default-features = false` while keeping Verus on its exact existing reference-picture-management surface.

Non-goals: expanding Verus onto new modules (`AGENTS.md`), unifying H.265 DPBs, or changing wire/decode output.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit):

- ✅ Export generic Verus-verified `Dpb<T>` + `PocTracker` from `kodecs-h264` with `default-features = false` and migrate both `kodecs-vaapi` and `kodecs-mpegts` (rejected: exporting `PocTracker` alone while keeping `kodecs-vaapi`'s separate unverified `cros-codecs` DPB; dropping unification).

Implementation:

1. **Generalize `kodecs-h264`'s Verus-verified DPB and extract `PocTracker`** (`kodecs-h264/src/decode/refs.rs`, `src/decode/decoder.rs`, `src/syntax/`):
   - `src/decode/refs.rs` already depends only on `crate::syntax::{Error, Mmco, Modification, Sps}` plus `Arc<Picture>` in 6 payload sites (`Frame`, `Ref`, `bump`, `flush`, `store`, `mark`). Parameterize `Dpb<T>` / `Frame<T>` over payload `T` (preserving all Verus specs/proofs and `kodecs-h264/verify/lib.rs`) and expose it without requiring the `decode` feature (`default-features = false`).
   - Extract ITU-T H.264 8.2.1 picture order count tracking (`PocTracker` covering POC types 0, 1, and 2, frame/field top+bottom POC, `frame_num` wrap, and MMCO 5 resets) from `src/decode/decoder.rs` into the syntax layer so decoders and remuxers share one implementation.
   - Ensure `kodecs-h264`'s `Decoder` uses the shared `Dpb<Arc<Picture>>` and `PocTracker` with zero regressions on all ITU conformance streams.
2. **Migrate `kodecs-vaapi` onto `kodecs-h264`'s `Dpb<T>` and `PocTracker`**:
   - Replace `kodecs-vaapi/src/codec/h264/{dpb.rs, picture.rs, dpb/model.rs}` (1,400 LoC) and `kodecs-vaapi/src/decode.rs`'s duplicated H.264 POC/gap/MMCO/ref-list-modification helpers (`L909-1165`, `L1596-1784`, ~445 LoC) with `kodecs-h264`'s generic `Dpb<Handle>` and `PocTracker`.
   - Preserve `kodecs-vaapi`'s understated-reorder-limit handling (`reorder_shortfall`) and VA-API surface-ID packing (`fill_va_h264_pic`, `build_pic_param`, `build_slice_param`), verifying against all ITU H.264 conformance streams and the `vaapi_h264` fuzz target.
   - Verify `kodecs-vaapi/Cargo.toml` uses `kodecs-h264` with `default-features = false` (also tracked in [dev-shell-verus-and-platforms](/quest/m1/dev-shell-verus-and-platforms.md) / [#467](https://github.com/moq-dev/kodecs/issues/467)).
3. **Migrate `kodecs-mpegts` onto `kodecs-h264`'s `PocTracker`**:
   - Replace `AvcPoc` in `kodecs-mpegts/src/video/timing.rs:384-490` (~110 LoC) with `kodecs-h264`'s `PocTracker` (handling both progressive frames and interlaced fields as `AvcPoc` does today).
   - Ensure `kodecs-mpegts/Cargo.toml:23` uses `kodecs-h264` with `default-features = false` so `kodecs-mpegts` never pulls in the software H.264 decoder/encoder.
4. **Verify**:
   - Run `nix develop --command just ci` (including `just verify` Verus proofs on Linux), `just reference`, `just miri` (`kodecs-vaapi`), and `just vaapi` on Intel/AMD hardware (noting any GPU gap).
   - Verify `cargo check -p kodecs-vaapi` and `cargo check -p kodecs-mpegts` build without enabling `kodecs-h264/decode` or `kodecs-h264/encode`.

## Hosts

- linux - Verus proofs (`just verify`) and `kodecs-vaapi` run on Linux

## Related

- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - sibling `kodecs-h264` breaking API work
- [Spike: Unify kodecs-vaapi around lazy Picture handles and a narrow high-level API](/quest/m2/kodecs-vaapi-picture-spike.md) - sibling `kodecs-vaapi` work
- [Consolidate kodecs-mpegts Annex-B and modules](/quest/m2/kodecs-mpegts/consolidate.md) - moves `video/timing.rs` cleanly
- [Fix macOS git, vaapi feature leak, Verus caching/args, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - sets `default-features = false` on `kodecs-vaapi` and `kodecs-mpegts`
