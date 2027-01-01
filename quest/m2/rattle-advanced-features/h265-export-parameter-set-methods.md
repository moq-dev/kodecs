# [S] Export kodecs-h265 parameter-set &self methods directly from Rattle

## Goal

Export `Sps::visible_rectangle`, `Sps::max_dpb_size`,
`SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` directly from
`kodecs-h265`'s native Rattle core (preserving their `&self` / `&Sps` Rust
signatures with zero `Vec` cloning), delete the four hand-written Rust wrapper
methods in `kodecs-h265/src/parser.rs:432-478` and the three free-function shim
exports in `kodecs-h265/snek.toml:44-46`, and re-prove `kodecs-h265`, closing
[#997](https://github.com/moq-dev/kodecs/issues/997).

Non-goals: changing public Rust signatures on `Sps`, `SpsMetadata`, or `Pps`
(e.g. exposing `SpsRef<'_>` or taking `Sps` by value); folding this work into
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md);
or pinning an untagged `snek` commit.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-import` triage of
[#997](https://github.com/moq-dev/kodecs/issues/997)):

- ✅ **Keep separate from
  [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)
  and wait for a tagged `snek` release containing
  [kixel-ai/snek#903](https://github.com/kixel-ai/snek/issues/903)** (rejected:
  folding into `bump-snek-v0-4-0-multi-root.md`, whose prerequisites
  `kixel-ai/snek#825`/`#859` are already merged while `#903` has no PR yet;
  rejected: closing `#997` and keeping the 47-line Rust shells permanently
  because [#996](https://github.com/moq-dev/kodecs/pull/996) explicitly
  deferred them and `VISION.md` prioritizes deleting workaround shims;
  rejected: taking `Sps` by value, which clones `Vec`-backed fields for
  `Arc<Sps>` callers and breaks semver).

Technical context verified on `snek-v0.3.0`:

- `Sps` and `SpsMetadata` hold `Vui -> Hrd -> Vec<SubLayerHrd>` where
  `SubLayerHrd` contains `Vec<CpbSpec>` (`kodecs-h265/src/hrd.rt:27-64`),
  making `is_shallow` false (`mir2rs/src/surface.rs:45-71`). As a result,
  `mir2rs` exports `&self` methods on `Sps` only on the borrowed view
  `SpsRef<'_>` and refuses `SpsMetadata` outright.
- **Non-receiver `&Sps` catch:** `Pps` itself is shallow, so the blocker on
  `Pps::scaling_lists(&self, sps: &Sps)` (`kodecs-h265/src/pps.rt:457-460`) is
  its second parameter `sps: &Sps` (`mir2rs/src/boundary.rs:384-396` emits
  `SpsRef<'_>` today, which would break `pps.scaling_lists(&sps)` in
  `kodecs-vaapi/src/decode/h265.rs:834` and
  `kodecs-h265/src/tests.rs:1962-1971`). Before implementing, confirm that
  [kixel-ai/snek#903](https://github.com/kixel-ai/snek/issues/903) covers
  non-receiver `&T` parameters as well as `&self` receivers; if not, file or
  expand the upstream issue and keep `Pps::scaling_lists` tracked rather than
  breaking semver.

1. **Add `SpsMetadata::visible_rectangle(&self)` in Rattle**:
   - Move the one-line `ChromaArrayType` rule from
     `kodecs-h265/src/parser.rs:459-463` into
     `SpsMetadata::visible_rectangle(&self)` in `kodecs-h265/src/sps.rt`,
     alongside `Sps::visible_rectangle` and `Sps::max_dpb_size`
     (`kodecs-h265/src/sps.rt:771-791`) and `Pps::scaling_lists`
     (`kodecs-h265/src/pps.rt:457-460`).
2. **Switch `kodecs-h265/snek.toml` from free-function shims to direct method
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
3. **Delete the four hand-written Rust wrapper methods**:
   - Remove `Sps::visible_rectangle`, `Sps::max_dpb_size`,
     `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` from
     `kodecs-h265/src/parser.rs:432-478`.
4. **Update `kodecs-h265/specs/Allows.antt`**:
   - Update `kodecs-h265/specs/Allows.antt:22-23` (`no_more` entries as needed
     for `SpsMetadata::visible_rectangle` and the directly exported methods).
5. **Prove, test, and verify zero semver regressions**:
   - Run `just rattle-prove` on Linux (x86-64 or ARM64) or ARM64 macOS and
     commit refreshed `kodecs-h265/mir/` records.
   - Run `nix develop --command just ci`, `just semver kodecs-h265` (proving
     zero public signature breaks across `kodecs-h265` and `kodecs-vaapi`), and
     `just rattle-package kodecs-h265` (offline crates.io build without `snek`
     on `PATH`).

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver kodecs-h265`, and `just rattle-package kodecs-h265` (x86-64/ARM64 Linux).

## Waiting

- kixel-ai/snek: [kixel-ai/snek#903](https://github.com/kixel-ai/snek/issues/903) lands `mir2rs` support for exporting `&self` methods and non-receiver `&T` parameters (needed for `Pps::scaling_lists(&self, sps: &Sps)`) on owned non-shallow `Value` structs without cloning `Vec`s or changing public Rust signatures to `SpsRef<'_>`, ships in a tagged `snek` release, and is pinned in root `snek.toml`; verify with `gh issue view 903 -R kixel-ai/snek` and root `snek.toml`.

## Closes

- [#997](https://github.com/moq-dev/kodecs/issues/997)

## Related

- [kixel-ai/snek#903](https://github.com/kixel-ai/snek/issues/903) - upstream `mir2rs` owned-value `&self` / `&T` export tracker
- [#996](https://github.com/moq-dev/kodecs/pull/996) - `snek-v0.3.0` bump that deferred these four shells
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - separate `snek-v0.4.0` pin bump quest
