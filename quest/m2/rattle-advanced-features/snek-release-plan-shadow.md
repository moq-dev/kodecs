# [M] Run snek release plan as a non-publishing shadow CI gate

## Goal

Configure `[release]` in root `snek.toml` and run `snek release plan` plus
dry-run materialization and package verification as a non-publishing Nightly
shadow CI check on `kodecs` once
[kixel-ai/snek#819](https://github.com/kixel-ai/snek/issues/819) (per-crate
`release = false` exclusions and semver feature-set selection) ships, validating
crate versions, `.rpkg.zst` interface diffs, generated Rust sources, checksums,
and native/FFI/Windows-only exclusions against `release-plz` with zero
publishing risk.

Non-goals: replacing `release-plz` publishing or deleting `.release-plz.toml`
(owned by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md));
`crates = [...]` discovery and its pin bump (owned by
[multi-root-snek-crates](/quest/m2/rattle-advanced-features/multi-root-snek-crates.md));
gating the merge queue on shadow runs; modifying `snek` upstream; or publishing
any crate to crates.io.

## Plan

Decided 2026-12-30 (orchestrator, `/quest-import` triage of
[#942](https://github.com/moq-dev/kodecs/issues/942)):

- ✅ Split `#942` into Stage 1 non-publishing shadow CI
  (`snek-release-plan-shadow.md`) and Stage 2 cutover
  (`replace-release-plz-with-snek-release.md`), gated on `bump-snek-v0-3-0.md`,
  `kixel-ai/snek#761`, and `kixel-ai/snek#819` (rejected: folding into
  `bump-snek-v0-3-0.md`, which would block the pin bump on `#761`/`#819`; a
  single big-bang replacement of `release-plz` without shadow parity; closing
  `#942`).

1. **`[release]` in root `snek.toml`**:
   - Keep `.release-plz.toml` and existing `release-plz` publishing in
     `.github/workflows/release.yml`, `just/nightly.just`, and `just/gate.just`
     untouched throughout Stage 1.
   - Verify `snek release` loads the full Cargo workspace via `cargo metadata`
     and skips Rattle checks for the 8 non-Rattle hardware FFI crates
     (`kodecs-alsa`, `kodecs-nvenc`, `kodecs-pipewire`, `kodecs-v4l`,
     `kodecs-vaapi`, plus the `release = false` platform crates
     `kodecs-mediacodec`, `kodecs-mediafoundation`, `kodecs-videotoolbox`), so
     `[release]` covers all 21 publishable crates alongside the 13 published
     Rattle crates (`kodecs-aac`, `kodecs-aec`, `kodecs-flv`, `kodecs-h264`,
     `kodecs-h265`, `kodecs-mp4`, `kodecs-mpegts`, `kodecs-opus`, `kodecs-rtmp`,
     `kodecs-rtsp`, `kodecs-srt`, `kodecs-webrtc`, `kodecs-yuv`) while skipping
     the 6 `publish = false` harness/reference crates automatically.
   - Add `[release]` to root `snek.toml` using `kixel-ai/snek#819`'s schema:
     - Exclude the 4 `release = false` crates currently listed in
       `.release-plz.toml:26-42` (`kodecs-mediacodec`, `kodecs-mediafoundation`,
       `kodecs-videotoolbox`, `kodecs-webrtc`), plus any additional
       `release = false` crate merged before Stage 1 runs (such as
       `kodecs-vkvideo`).
     - Scope semver feature sets to `[["default"]]` workspace-wide and
       `[["default"], ["session"]]` for `kodecs-webrtc` (matching
       `.release-plz.toml:14,40-42`), keeping non-semver features out of the
       stable API contract: `internals` (`kodecs-aac`, `kodecs-h264`,
       `kodecs-opus`), `fuzz` (the 7 publishable crates: `kodecs-aac`,
       `kodecs-mpegts`, `kodecs-nvenc`, `kodecs-pipewire`, `kodecs-rtmp`,
       `kodecs-srt`, `kodecs-vaapi`), and `kodecs-h265`'s `#[doc(hidden)]`
       `decode` feature.
     - Match `kodecs`'s `<package>-v<version>` tag format
       (`.release-plz.toml:16`) and configure `[release].policy` phase ceilings
       for `0.x` crates.
2. **Non-publishing Nightly shadow CI job and dry-run materialization**:
   - Add a read-only, non-publishing recipe in `just/nightly.just` wired into
     `.github/workflows/nightly.yml` only (not as a merge-queue gate in
     `quest.toml`, so unpublished PR MIR on queue candidates,
     `quest.toml:40-43`, and pre-existing merge-base breaks handled as warnings
     by `just/gate.just:537-538` never block unrelated PRs).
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
     - Across the **17 released crates** (all 21 publishable crates minus the
       4 `release = false` exclusions, adjusted for any crate promoted or added
       before Stage 1): planned crate versions, bump kinds, and inter-crate
       workspace dependency floor updates; Rattle `.rpkg.zst` interface diffs
       (`rpkg` schema v3) and `cargo-semver-checks` results across the
       configured feature sets; materialized generated Rust sources
       (`src/generated/**`), `mir/rpkg.sha256` / `mir/sources.sha256` /
       `manifest.sha256`, and unpacked `.crate` archive contents and checksums;
       and downstream lockfile resolution across the 12 released Rattle crates
       plus the 5 released Linux FFI crates (`kodecs-alsa`, `kodecs-nvenc`,
       `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi`).
     - Across the **4 excluded `release = false` crates** (Windows-only
       `kodecs-mediafoundation`, Android-only `kodecs-mediacodec`, Apple-only
       `kodecs-videotoolbox`, and `kodecs-webrtc`, plus any newer excluded
       crate): assert they are absent from both `release-plz` and
       `snek release plan` output.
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
       `kodecs-videotoolbox`, and `kodecs-webrtc`) and non-semver features
       (`internals`, `fuzz`, `kodecs-h265`'s `decode`) stay excluded without
       false failures.
   - Run `nix develop --command just ci` and
     `nix develop --command just rattle-package`.

## Hosts

- linux - run `snek release plan`, dry-run materialization/package parity checks against `release-plz`, negative tests, `just ci`, and `just rattle-package`.

## Required

- [multi-root-snek-crates](/quest/m2/rattle-advanced-features/multi-root-snek-crates.md) - pins a `snek` that reads the real `kodecs-*` directories

## Waiting

- kixel-ai/snek: a release containing [kixel-ai/snek#859](https://github.com/kixel-ai/snek/pull/859) (per-crate release exclusions and semver feature sets, closing `kixel-ai/snek#819`), pinned by `kodecs`; `snek-v0.3.0` predates it, so verify with `gh release list -R kixel-ai/snek` and root `snek.toml`

## Related

- [#942](https://github.com/moq-dev/kodecs/issues/942) - umbrella issue for adopting `snek release` (closed by Stage 2)
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - Stage 2 cutover replacing `release-plz` and deleting `.release-plz.toml`
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - fail-closed MIR and materialized-Rust freshness checks
- [kixel-ai/snek#761](https://github.com/kixel-ai/snek/issues/761) - multi-root and hyphenated crate directory support
- [kixel-ai/snek#783](https://github.com/kixel-ai/snek/issues/783) - preserve `#[non_exhaustive]` in `mir2rs`
- [kixel-ai/snek#819](https://github.com/kixel-ai/snek/issues/819) - per-crate `release = false` exclusions and semver feature-set selection
