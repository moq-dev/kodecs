# [M] Proven Rattle H.265 DPB in kodecs-h265 and VA-API migration

## Goal

Implement a generic, proven native-Rattle H.265 decoded picture buffer
`kodecs_h265::dpb::Dpb<H>` (mirroring `kodecs_h264::dpb::Dpb<H>`) covering
H.265 reference picture set derivation (8.3.2), reference picture list
construction (8.3.4), output bumping (C.5.2), and IRAP/RASL handling, migrate
`kodecs-vaapi/src/decode/h265.rs` onto it, and delete the forked `cros-codecs`
H.265 DPB (`kodecs-vaapi/src/codec/h265/{dpb.rs, dpb/model.rs, picture.rs}`).

Non-goals: changing `kodecs-vaapi`'s public API (handled in
[typed-api-and-shell.md](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md));
adding H.265 software pixel decoding or multi-layer/range-extension/SCC DPB
support.

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`): build the shared stateless H.265
`Dpb<H>` directly in `rattle/kodecs_h265` on top of the cleaned-up `0.6.0`
parser types so VA-API (and future Vulkan Video / V4L2 stateless backends) share
one proven core.

1. **Rattle H.265 DPB core (`rattle/kodecs_h265/src/dpb.rt`)**:
   - Write `#![total]`, `#![never_panics]`, zero-`unsafe` DPB state and
     transitions in `rattle/kodecs_h265/src/` (mirroring `kodecs-h264/src/dpb.rt`):
     - Keep today's storage capacity formula from
       `kodecs-vaapi/src/decode/h265.rs`: store up to
       `max(sps.max_dpb_size(), sps.max_dec_pic_buffering_minus1[highest] + 1).min(16)`
       frames (still admitting a picture within that ceiling when nothing can
       be bumped), while `max_dec_pic_buffering_minus1[highest] + 1` triggers
       C.5.2.2 bumping. Prove no out-of-bounds slot access, that no two
       reference frames in the buffer share a POC (`store` refuses a duplicate
       reference POC), and monotonic lowest-POC C.5.2.4 bumping order.
     - H.265 8.3.2 short-term and long-term reference picture set derivation
       (`StCurrBefore`, `StCurrAfter`, `StFoll`, `LtCurr`, `LtFoll`) and
       unused-reference marking: RPS derivation records missing entries as
       absent without failing, so intra slices or slices activating only
       present references still decode after packet loss; only reference-list
       construction or slice use of a missing entry returns a missing-reference
       error.
     - H.265 8.3.4 `RefPicList0` / `RefPicList1` construction with modification
       lists (`ref_pic_lists_modification`).
     - C.5.2.2 bumping checks (`max_num_reorder_pics` and
       `SpsMaxLatencyPictures` via `max_latency_increase_plus1`) plus IRAP
       draining and `NoRaslOutputFlag` RASL skipping.
   - Add Rattle proofs and permanent interpreter-vs-translation differential
     cases in `rattle/kodecs_h265/mir/cases.txt`.

2. **Thin `#[forbid(unsafe_code)]` Rust handle shell (`rattle/kodecs_h265/src/dpb.rs`)**:
   - Expose `kodecs_h265::dpb::Dpb<H>` moving caller-owned opaque handles `H`
     (hardware surfaces, `Arc`s, etc.) without `Rc<RefCell<_>>` interior
     mutability or `.unwrap()`, matching `kodecs_h264::dpb::Dpb<H>`'s ergonomics
     and `RefUnwindSafe`/`UnwindSafe` bounds.
   - Port the `klaw::history` DPB state-machine check from
     `kodecs-vaapi/src/codec/h265/dpb/model.rs` into `rattle/kodecs_h265` to
     verify the Rust handle-moving shell over bounded histories.
   - Add `kodecs-h265.opt-level = 3` in root `Cargo.toml`'s
     `[profile.dev.package]` (and update the comment explaining the DPB history
     models) so the ported `klaw` check stays fast in `just test`.
   - Document the Rattle MIR vs Rust-shell proof boundary in
     `rattle/kodecs_h265/README.md`.

3. **Migrate `kodecs-vaapi`, delete forked `cros-codecs` H.265 DPB, and update docs**:
   - Replace `kodecs-vaapi/src/decode/h265.rs`'s `Dpb<Handle>`, `RefPicSet`,
     and `PictureData` plumbing with `kodecs_h265::dpb::Dpb<Handle>`.
   - Delete `kodecs-vaapi/src/codec/h265/` (`dpb.rs`, `dpb/model.rs`,
     `picture.rs`, `h265.rs`), keep only `kodecs-vaapi/src/codec.rs`'s `Codec`
     enum, and remove the now-unused `klaw` dev-dependency from
     `kodecs-vaapi/Cargo.toml` and `kodecs-vaapi.opt-level = 3` from root
     `Cargo.toml`.
   - Update docs that pointed to the vendored H.265 DPB and its `klaw` model:
     `kodecs-vaapi/README.md` (Layout section), root `README.md` (crate table
     row for `kodecs-vaapi` and `kodecs-h265`), and module docs in
     `kodecs-vaapi/src/lib.rs` and `kodecs-vaapi/src/codec.rs`.
   - Preserve exact VA-API `VAPictureParameterBufferHEVC` /
     `VASliceParameterBufferHEVC` population, IRAP rollback/drain behavior, and
     all existing mock-driver, fuzz, bounds, and Miri tests.

4. **Verify**:
   - Run `just rattle-prove` on Linux and commit updated
     `rattle/kodecs_h265/mir/` records.
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown` check on `kodecs-h265`,
     `just miri kodecs-vaapi`, unit tests, and doctests).
   - Run `just vaapi` if the host has an Intel/AMD render node; otherwise note
     the GPU verification gap in the PR.

## Hosts

- linux - `just rattle-prove`, `just miri kodecs-vaapi`, and `just ci` run on Linux

## Required

- [kodecs-h265 API cleanup](/quest/m2/kodecs-h265-api-cleanup.md)

## Related

- [H.265 header writer](/quest/m2/kodecs-vaapi-rewrite/h265-header-writer.md)
- [typed API and shell](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md)
