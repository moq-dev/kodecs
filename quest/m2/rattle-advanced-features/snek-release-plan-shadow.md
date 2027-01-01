# [M] Run snek release plan as a non-publishing shadow CI gate

## Goal

Configure `[release]` in root `snek.toml` and run `snek release plan` plus
dry-run materialization and package verification as a non-publishing Nightly
shadow CI check on `kodecs` once
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)
pins `snek-v0.4.0` (bringing multi-root `crates = [...]` from
`kixel-ai/snek#761`/`#825` and per-crate `release = false` exclusions and
semver feature-set selection from `kixel-ai/snek#819`, on top of `snek-v0.3.0`'s
`rpkg` schema v3 and `#[non_exhaustive]` preservation from
`kixel-ai/snek#783`/`#799`), validating crate versions, `.rpkg.zst` interface
diffs (`rpkg` schema v3), generated Rust sources, checksums, and
native/FFI/platform-only exclusions against `release-plz` with zero publishing
risk.

Non-goals: replacing `release-plz` publishing or deleting `.release-plz.toml`
(owned by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md));
bumping the `snek` pin to `snek-v0.3.0` (owned by
[bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)) or
`snek-v0.4.0` / migrating multi-root `crates = [...]` and retiring
`just/rattle.py` staging (owned by
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md));
gating the merge queue on shadow runs; modifying `snek` upstream; or publishing
any crate to crates.io.

## Plan

Decided 2026-12-30 (orchestrator, `/quest-import` triage of
[#942](https://github.com/moq-dev/kodecs/issues/942)):

- ✅ Split `#942` into Stage 1 non-publishing shadow CI
  (`snek-release-plan-shadow.md`) and Stage 2 cutover
  (`replace-release-plz-with-snek-release.md`) (rejected: folding into
  `bump-snek-v0-3-0.md`; a single big-bang replacement of `release-plz` without
  shadow parity; closing `#942`).

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#988](https://github.com/moq-dev/kodecs/issues/988)):

- ✅ Move the `snek-v0.4.0` pin bump, multi-root `crates = [...]` migration,
  and `just/rattle.py` staging retirement to
  [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)
  (and `restore_non_exhaustive` removal to
  [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)),
  make this quest require `bump-snek-v0-4-0-multi-root.md`, and drop its
  redundant `## Waiting` section and duplicate layout/`restore_non_exhaustive`
  sub-steps (rejected: folding `#988` here into an `[L]` monolith).

1. **Configure `[release]` in root `snek.toml`**:
   - Keep `.release-plz.toml` and existing `release-plz` publishing in
     `.github/workflows/release.yml`, `just/nightly.just`, and `just/gate.just`
     untouched throughout Stage 1.
   - Verify `snek release` loads the full Cargo workspace via `cargo metadata`
     and skips Rattle checks for the 9 non-Rattle hardware FFI crates
     (`kodecs-alsa`, `kodecs-nvenc`, `kodecs-pipewire`, `kodecs-v4l`,
     `kodecs-vaapi`, plus the `release = false` platform crates
     `kodecs-mediacodec`, `kodecs-mediafoundation`, `kodecs-videotoolbox`,
     `kodecs-vkvideo`), so `[release]` covers all 22 publishable crates
     alongside the 13 published Rattle crates (`kodecs-aac`, `kodecs-aec`,
     `kodecs-flv`, `kodecs-h264`, `kodecs-h265`, `kodecs-mp4`, `kodecs-mpegts`,
     `kodecs-opus`, `kodecs-rtmp`, `kodecs-rtsp`, `kodecs-srt`, `kodecs-webrtc`,
     `kodecs-yuv`) while skipping the 6 `publish = false` harness/reference
     crates automatically.
   - Add `[release]` to root `snek.toml` using `kixel-ai/snek#819`'s schema:
     - Exclude the 5 `release = false` crates currently listed in
       `.release-plz.toml:26-46` (`kodecs-mediacodec`, `kodecs-mediafoundation`,
       `kodecs-videotoolbox`, `kodecs-webrtc`, `kodecs-vkvideo`), plus any
       additional `release = false` crate merged before Stage 1 runs.
     - Scope semver feature sets to `[["default"]]` workspace-wide and
       `[["default"], ["session"]]` for `kodecs-webrtc` (matching
       `.release-plz.toml:14,40-42`), keeping every other non-default feature
       out of the stable API contract — including `internals` (`kodecs-aac`,
       `kodecs-h264`, `kodecs-h265`, `kodecs-opus`), `fuzz` (the 11 publishable
       crates: `kodecs-aac`, `kodecs-alsa`, `kodecs-mpegts`, `kodecs-nvenc`,
       `kodecs-pipewire`, `kodecs-rtmp`, `kodecs-srt`, `kodecs-v4l`,
       `kodecs-vaapi`, `kodecs-videotoolbox`, `kodecs-vkvideo`), and
       `kodecs-h265`'s `#[doc(hidden)]` `decode` feature.
     - Match `kodecs`'s `<package>-v<version>` tag format
       (`.release-plz.toml:16`) and configure `[release].policy` phase ceilings
       for `0.x` crates.
2. **Non-publishing Nightly shadow CI job and dry-run materialization**:
   - Add a read-only, non-publishing recipe in `just/nightly.just` wired into
     `.github/workflows/nightly.yml` only (not as a merge-queue gate in
     `quest.toml`, so unpublished PR MIR on queue candidates,
     `quest.toml:40-43`, and pre-existing merge-base breaks handled as warnings
     by `just/gate.just:655-682` never block unrelated PRs).
   - Keep the job strictly read-only (`contents: read`, no `id-token: write`,
     no publishing secrets), running on `kodecs`'s exact `Cargo.lock` and
     `HEAD`:
     - `snek release plan` across the workspace; and
     - dry-run `snek release bump` / materialization and
       `snek rs verify-package` inside a clean temporary worktree so `HEAD` is
       never mutated.
3. **Parity comparison against `release-plz`**:
   - Compare `snek release plan` and dry-run materialization/bump side-by-side
     against `release-plz` on the exact same `kodecs` commit and `Cargo.lock`:
     - Across the **17 released crates** (all 22 publishable crates minus the
       5 `release = false` exclusions, adjusted for any crate promoted or added
       before Stage 1): planned crate versions, bump kinds, and inter-crate
       workspace dependency floor updates; Rattle `.rpkg.zst` interface diffs
       (`rpkg` schema v3) and `cargo-semver-checks` results across the
       configured feature sets; materialized generated Rust sources
       (`src/generated/**`), `mir/rpkg.sha256` / `mir/sources.sha256` /
       `manifest.sha256`, and unpacked `.crate` archive contents and checksums;
       and downstream lockfile resolution across the 12 released Rattle crates
       plus the 5 released Linux FFI crates (`kodecs-alsa`, `kodecs-nvenc`,
       `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi`).
     - Across the **5 excluded `release = false` crates** (Windows-only
       `kodecs-mediafoundation`, Android-only `kodecs-mediacodec`, Apple-only
       `kodecs-videotoolbox`, `kodecs-webrtc`, and `kodecs-vkvideo`, plus any
       newer excluded crate): assert they are absent from both `release-plz`
       and `snek release plan` output.
   - File upstream `kixel-ai/snek` issues for any parity discrepancy, schema
     bug, or false positive instead of adding `kodecs` workarounds.
4. **Negative checks and verification**:
   - Exercise and verify fail-closed behavior locally / in automated shadow
     tests without publishing:
     - Unannounced breaking public Rust API or `.rpkg.zst` interface changes
       fail `snek release plan`.
     - Missing or stale MIR cache / missing materialization fails closed rather
       than silently skipping a crate.
     - Excluded `release = false` crates (including Windows-only
       `kodecs-mediafoundation`, Android-only `kodecs-mediacodec`, Apple-only
       `kodecs-videotoolbox`, `kodecs-webrtc`, and `kodecs-vkvideo`) and
       non-semver features (`internals`, `fuzz`, `kodecs-h265`'s `decode`) stay
       excluded without false failures.
   - Run `nix develop --command just ci` and
     `nix develop --command just rattle-package`.

## Hosts

- linux - run `snek release plan`, dry-run materialization/package parity checks against `release-plz`, negative tests, `just ci`, and `just rattle-package`.

## Required

- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - pins `snek-v0.4.0` (including `kixel-ai/snek#761`/`#825` multi-root `crates = [...]` and `kixel-ai/snek#819` release exclusions, after `bump-snek-v0-3-0` landed `rpkg` schema v3 and `kixel-ai/snek#783`) and retires `just/rattle.py` staging

## Related

- [#942](https://github.com/moq-dev/kodecs/issues/942) - umbrella issue for adopting `snek release` (closed by Stage 2)
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - `snek-v0.3.0` pin bump landing `rpkg` schema v3 and `kixel-ai/snek#783`/`#799` `#[non_exhaustive]` preservation
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - prerequisite `snek-v0.4.0` pin bump and multi-root `crates = [...]` migration
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - Stage 2 cutover replacing `release-plz` and deleting `.release-plz.toml`
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - fail-closed MIR and materialized-Rust freshness checks
- [kixel-ai/snek#761](https://github.com/kixel-ai/snek/issues/761) - multi-root and hyphenated crate directory support
- [kixel-ai/snek#783](https://github.com/kixel-ai/snek/issues/783) - preserve `#[non_exhaustive]` in `mir2rs`
- [kixel-ai/snek#819](https://github.com/kixel-ai/snek/issues/819) - per-crate `release = false` exclusions and semver feature-set selection
- [kixel-ai/snek#825](https://github.com/kixel-ai/snek/pull/825) - multi-root `crates = [...]` implementation
