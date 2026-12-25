# [L] Spike: Unify kodecs-vaapi H.264 DPB and kodecs-mpegts AvcPoc onto kodecs-h264

## Goal

Implement as a breaking spike and evaluate while and after implementing whether
generalizing `kodecs-h264`'s Verus-verified `refs::Dpb` into `Dpb<T>` behind a
syntax-level Cargo feature (`dpb`, without pulling in the software pixel
decoder) and extracting a shared H.264 §8.2.1 `Poc` tracker (handling both
progressive frames and interlaced fields) deletes ~1,350 LOC of unverified
cros-codecs fork from `kodecs-vaapi` (`codec/h264/{dpb.rs,picture.rs}` and
`decode.rs` marking/MMCO/ref-list/POC glue) plus ~100 LOC of `AvcPoc` from
`kodecs-mpegts`, while keeping Verus proofs, `klaw::history` DPB models, and
`just vaapi` green.

Build the full change in a draft PR (no compatibility shims), run
`nix develop --command just ci` (including `just verify`), `just reference`, and
`just vaapi` (or note any GPU gap), report the real before/after diff (net LOC
delta, public `kodecs-h264` API ergonomics, Verus proof impact on generic
`Dpb<T>`, bug classes eliminated, and any friction), and pause at a
`Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping
(never auto-merge).

Non-goals: unifying H.265 DPB (`kodecs-vaapi/src/codec/h265/dpb.rs`) or editing
hand-written `kodecs-h265` ahead of
[#539](https://github.com/moq-dev/kodecs/issues/539).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` code/docs/TCB audit + DPB
unification brainstorm):

- ✅ Run as an `[L]` `m2` breaking spike to evaluate public `kodecs-h264`
  `Dpb<T>` API ergonomics and Verus generic proof impact before committing
  (rejected: committing directly to public `Dpb<T>` without a spike; `Poc`-only;
  dropping).
- ✅ Preserve `kodecs-vaapi`'s understated-`max_num_reorder_frames`
  `reorder_shortfall` slack (`codec/h264/dpb.rs:414-436`) via a caller policy
  while keeping `kodecs-h264::Decoder`'s strict `Error::Order` (rejected:
  refusing real-world encoders that understate VUI reordering on VA-API).

Changes to build and evaluate:

1. **Generic Verus-verified `Dpb<T>` behind a syntax-level `dpb` feature (`kodecs-h264/src/decode/refs.rs`, `kodecs-h264/Cargo.toml`)**:
   - Generalize `refs::Dpb` / `refs::Frame` from hardcoded `Arc<Picture>` to a
     generic payload `T` (`Dpb<T>`, `Frame<T> { pic: Option<T>, ... }`) so
     `kodecs-h264::Decoder` uses `Dpb<Arc<Picture>>` and `kodecs-vaapi` uses
     `Dpb<Handle>`, keeping all Verus invariants intact (`just verify`).
   - Gate the DPB module on a lightweight feature (e.g. `dpb = []`, implied by
     `decode`) so `kodecs-vaapi` can depend on `kodecs-h264` without the
     software pixel decoder (`default-features = false, features = ["dpb"]`,
     advancing [#467](https://github.com/moq-dev/kodecs/issues/467)).
   - Support both strict `Error::Order` (`kodecs-h264::Decoder`) and
     caller-managed `reorder_shortfall` slack (`kodecs-vaapi`) on one shared
     Verus-verified marking, MMCO 1–6, gap-invention, ref-list, and C.4.5.3
     bumping state machine.
2. **Shared §8.2.1 `Poc` tracker (`kodecs-h264` syntax -> `kodecs-h264::Decoder`, `kodecs-vaapi`, `kodecs-mpegts`)**:
   - Extract one checked H.264 §8.2.1 `Poc` tracker supporting both progressive
     frames and interlaced fields (`field_pic`, `bottom_field`) with checked
     `i128` Cycle POC arithmetic (reconciling `kodecs-mpegts`'s `i64` vs
     `kodecs-vaapi`'s `i128`).
3. **Delete `kodecs-vaapi`'s cros-codecs H.264 DPB fork and `kodecs-mpegts`'s `AvcPoc`**:
   - Port `kodecs-vaapi/src/decode.rs` onto `kodecs_h264::dpb::Dpb<Handle>` and
     `kodecs_h264::Poc`, deleting `kodecs-vaapi/src/codec/h264/dpb.rs`
     (815 LOC), `picture.rs` (130 LOC), and ~400 LOC of DPB/MMCO/ref-list/POC
     glue in `decode.rs`—eliminating silent `sliding_window_marking` exhaustion
     (`warn! + break`) and silent past-end ref-list clamping.
   - Port `kodecs-vaapi`'s `klaw::history` DPB model (`codec/h264/dpb/model.rs`)
     onto the unified `Dpb<T>` so bounded model checking continues to exercise
     VA-API's exact driver loop on top of the Verus-verified core.
   - Port `kodecs-mpegts/src/video/timing.rs` onto `kodecs_h264::Poc`, deleting
     `AvcPoc` (~100 LOC).
4. **Verify & evaluate**:
   - Run `nix develop --command just ci` (including `just verify`),
     `just reference`, and `just vaapi` (note any host GPU gap).
   - Report in the draft PR: net LOC delta, public `kodecs-h264` API surface,
     Verus proof status/runtime impact, bug classes eliminated, and any
     ergonomic friction, then pause under PR `## Waiting` with a `Maintainer:`
     keep/revise/drop decision.

## Hosts

- linux - Verus proofs (`just verify`) and `kodecs-vaapi` run on Linux

## Related

- [Shared H.264 tables and scope](/quest/m1/h264-shared-tables-and-scope.md) - shares Table A-1, scope, and zig-zag tables first
- [kodecs-h264 API spike](/quest/m2/kodecs-h264-api-spike.md) - sibling `kodecs-h264` breaking API spike
- [kodecs-vaapi Picture spike](/quest/m2/kodecs-vaapi-picture-spike.md) - sibling `kodecs-vaapi` refactor
- [#467](https://github.com/moq-dev/kodecs/issues/467) - `kodecs-vaapi` depending on `kodecs-h264` with `default-features = false`
