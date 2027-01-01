# [S] Export kodecs-h265 parameter-set &self methods directly from Rattle

## Goal

Replace `Hrd.sub_layers: Vec<SubLayerHrd>` with `[Option<SubLayerHrd>; 7]` (a
`0.x` breaking change on `Hrd.sub_layers` that makes `Sps` and `SpsMetadata`
shallow), export `Sps::visible_rectangle`, `Sps::max_dpb_size`,
`SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` directly from
`kodecs-h265`'s native Rattle core (preserving their `&self` / `&Sps` Rust
signatures with zero `Vec` cloning), delete the four hand-written Rust wrapper
methods in `kodecs-h265/src/parser.rs:432-478` and the three free-function shim
exports in `kodecs-h265/snek.toml:44-46`, and re-prove `kodecs-h265`, closing
[#997](https://github.com/moq-dev/kodecs/issues/997).

Non-goals: changing public Rust signatures on `Sps::visible_rectangle`,
`Sps::max_dpb_size`, `SpsMetadata::visible_rectangle`, or `Pps::scaling_lists`
(e.g. exposing `SpsRef<'_>` or taking `Sps` by value); making `Sps` opaque;
folding this work into
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md);
or requiring upstream `snek` changes.

## Plan

Decided 2027-01-01 (maintainer):

- ✅ **Replace `Hrd.sub_layers: Vec<SubLayerHrd>` with
  `[Option<SubLayerHrd>; 7]` so `Sps` and `SpsMetadata` satisfy `mir2rs`
  `is_shallow` on pinned `snek-v0.3.0`**, deleting the four Rust wrapper
  methods and three free-function shim exports with zero `Vec` cloning and no
  `snek` changes (rejected: dropping the quest and keeping the 47-line Rust
  forwarding shells permanently; rejected: making `Sps` opaque;
  [kixel-ai/snek#903](https://github.com/kixel-ai/snek/issues/903) was closed
  `NOT_PLANNED` under `#639`'s zero-hidden-copy boundary contract).

Technical context verified on pinned `snek-v0.3.0`:

- `mir2rs` already supports zero-copy `&self` and non-receiver `&T` exports on
  owned `Value` structs whenever `is_shallow` is true (`incoming_shared` via
  `rt::vec_ref_parts`, zero allocation/copying).
- In `kodecs-h265`, `Pps` is already shallow (`[Vec<u16>; 3]`). Both `Sps` and
  `SpsMetadata` fail `is_shallow` solely because
  `Vui -> Hrd -> sub_layers: Vec<SubLayerHrd>`, where `SubLayerHrd` contains
  `nal: Vec<CpbSpec>` and `vcl: Vec<CpbSpec>` (`kodecs-h265/src/hrd.rt:27-75`),
  forming a nested non-exact `Vec`.
- `Hrd.sub_layers` is spec-bounded to at most `MAX_SUB_LAYERS = 7` sub-layers
  (`kodecs-h265/src/hrd.rt:5,73-74,178`), matching `Sps`'s existing `[u8; 7]` /
  `[u32; 7]` sub-layer arrays (`kodecs-h265/src/sps.rt:544-548`). Replacing
  `Vec<SubLayerHrd>` with `[Option<SubLayerHrd>; 7]` removes the only nested
  non-exact `Vec`: `mir2rs`'s `is_shallow` lowers arrays and `Option`s of
  structs containing `Vec<CpbSpec>` zero-copy, unlocking direct exports of
  `Sps::visible_rectangle`, `Sps::max_dpb_size`,
  `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists(&self, sps: &Sps)`
  on pinned `snek-v0.3.0` today.
- **Size trade-off:** replacing `Vec<SubLayerHrd>` with
  `[Option<SubLayerHrd>; 7]` grows `Hrd` inline by ~450 B, which is acceptable
  because `Sps` is already stored as `Arc<Sps>` in decoders and `Vui` is
  optional.

1. **Change `Hrd.sub_layers` to `[Option<SubLayerHrd>; 7]`**:
   - Update `Hrd.sub_layers` (`kodecs-h265/src/hrd.rt:74`) and `Hrd::inferred`,
     `Hrd::new`, `Hrd::read`, and `Hrd::try_clone`
     (`kodecs-h265/src/hrd.rt:141-193`) from `Vec<SubLayerHrd>` to
     `[Option<SubLayerHrd>; 7]`.
   - Update `hash_hrd` in `kodecs-h265/src/record.rt:41-66` to hash the
     `[Option<SubLayerHrd>; 7]` array.
   - Update the HRD specs and proofs: `LayersWithin` and `HrdWithin` in
     `kodecs-h265/specs/Lib.antt:43-49`, `layers_snoc` in
     `kodecs-h265/proofs/Lib.antt:92-94`, and `hrd-impl-Hrd-read` in
     `kodecs-h265/proofs/Invariants.antt:65-69` (checking `vps.rt` and `vui.rt`
     which pass `Hrd` through `HrdWithin`).
   - Update tests indexing `Hrd.sub_layers` in `kodecs-h265/src/tests.rs:556-557`.
2. **Add `SpsMetadata::visible_rectangle(&self)` in Rattle**:
   - Move the one-line `ChromaArrayType` rule from
     `kodecs-h265/src/parser.rs:459-463` into
     `SpsMetadata::visible_rectangle(&self)` in `kodecs-h265/src/sps.rt`,
     alongside `Sps::visible_rectangle` and `Sps::max_dpb_size`
     (`kodecs-h265/src/sps.rt:771-791`) and `Pps::scaling_lists`
     (`kodecs-h265/src/pps.rt:457-460`).
3. **Switch `kodecs-h265/snek.toml` from free-function shims to direct method
   exports**:
   - Replace the three free-function exports in `kodecs-h265/snek.toml:44-46`
     (`kodecs_h265::sps::visible_rectangle`, `kodecs_h265::sps::max_dpb_size`,
     `kodecs_h265::pps::scaling_lists`) with direct method exports for
     `Sps::visible_rectangle`, `Sps::max_dpb_size`,
     `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists`.
   - None of the three free functions are publicly re-exported in
     `kodecs-h265/src/lib.rs:36-46` or `kodecs-h265/src/internals.rs:1-4`;
     delete any now-unused free-function wrappers if internal `.rt` callers do
     not need them.
4. **Delete the four hand-written Rust wrapper methods**:
   - Remove `Sps::visible_rectangle`, `Sps::max_dpb_size`,
     `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` from
     `kodecs-h265/src/parser.rs:432-478`.
5. **Update `Allows.antt`, prove, test, and check semver**:
   - Update `kodecs-h265/specs/Allows.antt:22-23` (`no_more` entries as needed
     for `SpsMetadata::visible_rectangle` and the directly exported methods).
   - Run `just rattle-prove` on Linux (x86-64 or ARM64) or ARM64 macOS and
     commit refreshed `kodecs-h265/mir/` records.
   - Run `nix develop --command just ci`, `just rattle-package kodecs-h265`
     (offline crates.io build without `snek` on `PATH`), and
     `just semver kodecs-h265` — mark the implementation PR title `!` for the
     intentional `0.x` breaking change to `Hrd.sub_layers`, while verifying the
     four method signatures and `kodecs-vaapi` callers
     (`kodecs-vaapi/src/decode/h265.rs:834`, `kodecs-h265/src/tests.rs:1962-1971`)
     are unchanged.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver kodecs-h265`, and `just rattle-package kodecs-h265` (x86-64/ARM64 Linux).

## Closes

- [#997](https://github.com/moq-dev/kodecs/issues/997)

## Related

- [kixel-ai/snek#903](https://github.com/kixel-ai/snek/issues/903) - closed `NOT_PLANNED` (working as designed under `#639`); guided making `Hrd.sub_layers` a fixed-size `[Option<SubLayerHrd>; 7]` array so `Sps` and `SpsMetadata` satisfy `is_shallow`
- [#996](https://github.com/moq-dev/kodecs/pull/996) - `snek-v0.3.0` bump that deferred these four shells
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - separate `snek-v0.4.0` pin bump quest
