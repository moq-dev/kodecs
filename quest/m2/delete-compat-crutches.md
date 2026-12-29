# [S] Delete legacy compat crutches in kodecs-mp4 and kodecs-h265

## Goal

Eliminate two lingering `0.x` compatibility shims that violate `VISION.md`'s
misuse-proof, fail-loud, prune-freely principles: delete `Mux::mp4_atom`
(`legacy: true`, `mp4-atom 0.18.0` byte-compat mode) from `kodecs-mp4`, and
switch `kodecs-h265`'s `VpsBuilder::framerate` / `SpsBuilder::framerate` to
`NonZeroU32` while deleting `Tools::FALLBACK` and the silent `framerate(0) ->
time_scale = 1` fallback—shipping clean breaking `0.x` bumps with updated
`MIGRATE.md` guides.

Non-goals: adopting `kodecs-mp4` in `moq-dev/moq` (tracked downstream in
`moq-dev/moq`'s `quest/0.24/kodecs-mp4.md`); rewriting `kodecs-mp4` or
`kodecs-h265` wire formats for valid CMAF / H.265 inputs.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Delete `Mux::mp4_atom` in `kodecs-mp4` before `moq-dev/moq` adopts
  `kodecs-mp4` (verified zero `Mux::mp4_atom` callers in `moq-dev/moq`), and
  follow up `#847`'s non-breaking `0.6.x` fix with the clean breaking
  `kodecs-h265` `NonZeroU32` framerate + `Tools::FALLBACK` deletion (rejected:
  keeping legacy `mp4-atom` compat and silent `framerate(0)` fallbacks on
  `0.x` crates).

1. **Delete `Mux::mp4_atom` from `kodecs-mp4` (breaking `0.2 -> 0.3`)**:
   - Remove `legacy: bool` and `Mux::mp4_atom` from
     `kodecs-mp4/src/fmp4/mod.rs:226-248`, and remove only `mux.rt`'s
     `info.legacy` writer-mode branches in `.rt` (re-proving if `.rt` changes).
     **Keep** the unrelated recording/repair path's `legacy` index recognition
     in `movie.rt`, `record.rt`, and `repair.rt:233` (including
     `tests/data/legacy-chapters.mp4`) so `mp4::Repair` continues recognizing
     valid older recordings as needing no repair.
   - Update `kodecs-mp4/src/fuzz.rs`, `kodecs-mp4/tests/fmp4.rs`, and
     `kodecs-mp4/README.md:70-77` so `Mux::new` (CMAF `default-base-is-moof`)
     is the sole fragment-writing mode.
   - Document the removal in `kodecs-mp4/MIGRATE.md`.
2. **Make `kodecs-h265` framerate misuse-proof and remove `Tools::FALLBACK` (breaking `0.6 -> 0.7`)**:
   - Change `VpsBuilder::framerate` and `SpsBuilder::framerate` in
     `kodecs-h265` (`rattle/kodecs_h265/src/write.rs` or `kodecs-h265/src/write.rs`
     if unified first) from `u32` to `NonZeroU32`, deleting the silent
     `framerate(0) -> time_scale = 1` fallback.
   - Delete `Tools::FALLBACK` and any tests/docs referencing it.
   - Update workspace callers (`kodecs-vaapi/src/encode/h265.rs`, which `#847`
     already moves to `.max(1)`, plus `kodecs-vkvideo` if landed) to pass
     `NonZeroU32`.
   - Document the breaking changes in `kodecs-h265`'s `MIGRATE.md`.
3. **Announce breaking changes cleanly and verify**:
   - Use a conventional breaking commit (`!:` or `BREAKING CHANGE:` footer) so
     `release-plz` and `just semver` bump `kodecs-mp4` and `kodecs-h265`
     cleanly.
   - Run `just rattle-prove` (if any `.rt` changed), `nix develop --command just ci`,
     `just rattle-package`, and `just semver` on Linux.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just semver`.

## Required

- [h265-writer-and-mp4-poison-fixes](/quest/m1/h265-writer-and-mp4-poison-fixes.md) - lands the `kodecs-vaapi` `.max(1)` migration and `SpsBuilder` validation fixes first (open PR `#847`)

## Related

- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - may move `rattle/kodecs_h265` to `kodecs-h265/`
