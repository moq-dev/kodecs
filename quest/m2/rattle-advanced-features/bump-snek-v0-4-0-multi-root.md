# [M] Bump snek to snek-v0.4.0, adopt multi-root crates, and retire staging

## Goal

Bump `kodecs`'s pinned `snek` toolchain from `snek-v0.3.0` to `snek-v0.4.0`
(the first release containing both
[kixel-ai/snek#825](https://github.com/kixel-ai/snek/pull/825), commit
`63165055e`, and
[kixel-ai/snek#859](https://github.com/kixel-ai/snek/pull/859), commit
`18f9c4901`, closing
[kixel-ai/snek#819](https://github.com/kixel-ai/snek/issues/819)), migrate
root `snek.toml` from `crates-dir = "rattle"` to multi-root
`crates = ["rattle/*", "kodecs-*"]`, retire `just/rattle.py`'s temporary-Git
staging layer and `build.rs` Python indirection across all 14 Rattle crates,
and re-prove all 14 Rattle crates on real repository-relative checkout paths.

Non-goals: configuring `[release]` or Nightly shadow CI (owned by
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md));
deleting `just/rattle.py`'s non-staging `check`, offline `.crate` closure
`package`/`verify()`, `mir-{scope,check,upload,verify}`, or `release` commands
(`release` is retired later by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md));
pinning an untagged `snek` `main` commit (`flake.nix:68-89` and
`.github/workflows/nightly.yml:799-811` fetch tagged release archives verified
by `nix/<tag>.json`); or disabling `text` normalization on non-Rattle Rust
`.rs` / `Cargo.toml` files in `.gitattributes`.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#988](https://github.com/moq-dev/kodecs/issues/988)):

- ✅ Split `#988` into this dedicated `[M]` quest gated on
  [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)
  and the published `snek-v0.4.0` release, and have
  [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
  require it (rejected: folding `#988` into `snek-release-plan-shadow.md` as an
  `[L]` monolith mixing a breaking pin bump, 14-crate re-prove, and 14
  `build.rs` rewrites with `[release]` config and Nightly shadow CI; closing
  `#988` as premature while upstream `#825` is already merged on `main`; using
  `kodecs-*/** -text` in `.gitattributes`; pinning an untagged `snek` `main`
  commit).

1. **Bump the `snek` pin to `snek-v0.4.0`**:
   - Update `[upstream.snek]` in root `snek.toml` to the published
     `snek-v0.4.0` tag and commit, replace `nix/snek-v0.3.0.json` with
     `nix/snek-v0.4.0.json` (all four platform `SHA256SUMS` entries), and
     update `[rattle]` `commit` and
     `[rattle.hosts.{x86_64-linux,aarch64-linux,aarch64-darwin}]` (`compiler`,
     `stdlib`, `manifest`) from `snek-v0.4.0`'s `snek.toml`.
   - Adopt any `snek-v0.4.0` manifest schema additions (e.g., `[tools]` if
     applicable), verify the `[upstream.snek]` Nightly benchmark baseline-drop
     guard from `bump-snek-v0-3-0.md` (`.github/workflows/nightly.yml:448-452`)
     stays intact so Nightly handles the `crates-dir` -> `crates` break
     cleanly, and remove any colliding manual `impl Debug for api::*` if
     [kixel-ai/snek#832](https://github.com/kixel-ai/snek/pull/832)'s opaque
     `Debug` impls ship in `snek-v0.4.0` and collide.
2. **Migrate root `snek.toml` to multi-root `crates = [...]` and targeted `.gitattributes`**:
   - Replace `crates-dir = "rattle"` in root `snek.toml` with
     `crates = ["rattle/*", "kodecs-*"]`. Audit on `HEAD` confirmed 14 Rattle
     crates (13 top-level `kodecs-*` + `rattle/rbsp`), 0 nested Rattle crates,
     0 `-` -> `_` crate-name collisions, and 0 stray `proofs/`/`specs/`/
     `lemmas/` directories across the 15 non-Rattle `kodecs-*` directories
     (`snek_manifest::is_rattle_part` hashes only `src/**/*.rt` and
     `{specs,lemmas,proofs}/**/*.antt`).
   - Add targeted Rattle-only `.gitattributes` rules alongside
     `rattle/** -text`:
     - `kodecs-*/src/**/*.rt -text`
     - `kodecs-*/specs/**/*.antt -text`
     - `kodecs-*/lemmas/**/*.antt -text`
     - `kodecs-*/proofs/**/*.antt -text`
     - `kodecs-*/mir/** -text`
     Explicitly do **not** use `kodecs-*/** -text`, so Rust `.rs` and
     `Cargo.toml` files retain `* text=auto eol=lf` normalization on Windows.
   - Verify `quest.toml` `paths` and `inputs` cover `.gitattributes` (landed by
     `bump-snek-v0-3-0.md`) and update any stale staging references if needed.
3. **Retire `just/rattle.py` temp-git staging and `build.rs` Python indirection**:
   - Delete `location()`, `workspace()`, `update_records()`, and the `emit`
     subcommand in `just/rattle.py:262-330,522,540-545` (reflink temp-git
     staging, not symlinks) so `just/rattle.py` invokes `snek` directly against
     the real checkout root, while **keeping** scoped parallel `check`, offline
     `.crate` closure `package`/`verify()`, `mir-{scope,check,upload,verify}`,
     and `release` materialization (`release` is retired later by
     [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)).
     Note that removing `workspace()`/`update_records()` drops all-or-nothing
     record copy-back on `just rattle-prove` (`just/rattle.py:25-26,599-606`):
     accept per-crate record updates directly on the real checkout (recovering
     from a partial proof failure by fixing the failing crate and re-running
     `just rattle-prove`, or `git checkout -- */mir/`) rather than keeping a
     staging copy layer just for rollback.
   - Replace `python just/rattle.py emit <crate>` across all 14 `build.rs`
     files (`kodecs-aac/build.rs`, `kodecs-aec/build.rs`, `kodecs-flv/build.rs`,
     `kodecs-h264/build.rs`, `kodecs-h265/build.rs`, `kodecs-mp4/build.rs`,
     `kodecs-mpegts/build.rs`, `kodecs-opus/build.rs`, `kodecs-rtmp/build.rs`,
     `kodecs-rtsp/build.rs`, `kodecs-srt/build.rs`, `kodecs-webrtc/build.rs`,
     `kodecs-yuv/build.rs`, and `kodecs-rbsp-harness/build.rs`) with direct
     `snek fetch` + `snek rs emit` calls run from the repository root
     (`.current_dir("..")`) with `.env_remove("CARGO_MANIFEST_DIR")` (matching
     `just/rattle.py:645-646`, unless verified that `snek-v0.4.0` no longer
     lets `CARGO_MANIFEST_DIR` override `cwd`), removing `../just/rattle.py`
     from their `rerun-if-changed` lists so `cargo build` no longer needs
     Python.
   - Update `just/rattle.py`'s `mir/sources.sha256` prefix stripping (added by
     [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md))
     from `rattle/<crate_name>/` to `<crate_dir>/` (e.g., `kodecs-aac/`).
4. **Re-prove and verify**:
   - Run `just rattle-prove` on Linux to rewrite all 14 crates'
     `mir/sources.sha256` and `mir/rpkg.sha256` on real repo-relative paths
     (`kodecs-aac/src/adts.rt`, etc.; never `--upload` from a PR — protected
     `main` `.github/workflows/release.yml:64-109` uploads and verifies MIR).
   - Verify `snek prove --write` accepts the targeted `.gitattributes` patterns
     (`git check-attr`) while Rust `.rs` and `Cargo.toml` files remain
     `text=auto` with `eol=lf`.
   - Verify zero `.rpkg` semantic drift vs the pre-bump baseline (path-only
     `mir/sources.sha256` rewrite unless `snek-v0.4.0`'s compiler/stdlib
     advances MIR).
   - Verify negative cases: legacy `crates-dir` / unknown keys in root
     `snek.toml` fail closed, and stale or missing `mir/` ledgers fail closed.
   - Run `nix develop --command just ci` (native + `wasm32`) and
     `nix develop --command just rattle-package` (offline without `snek` on
     `PATH`), and confirm `cargo build` runs with no `python` invocation from
     `build.rs`.

## Hosts

- linux - refresh `mir/` records and run `just ci` and `just rattle-package`.
- macos - verify `aarch64-darwin` `snek-v0.4.0` pin and proving.

## Required

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - baseline `snek-v0.3.0` pin bump (kebab-case `snek.toml`, `rpkg` schema v3, `restore_non_exhaustive` removal, and Windows `.zip` fix)
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - lands `just/rattle.py` SHA-256 verification and the 13 `build.rs` guards before this quest retires `workspace()` / `emit` and switches `mir/sources.sha256` prefixes from `rattle/<crate_name>/` to `<crate_dir>/`

## Waiting

- kixel-ai/snek: release `snek-v0.4.0` containing both `kixel-ai/snek#825` (commit `63165055e`, multi-root `crates = [...]`) and `kixel-ai/snek#859` (commit `18f9c4901`, closing `kixel-ai/snek#819` per-crate release exclusions and semver feature sets; tracked in `kixel-ai/snek` `quest/m22/release-snek-v0-4-0.md`); verify with `gh release view snek-v0.4.0 -R kixel-ai/snek` showing all platform archives and `SHA256SUMS` and `gh api repos/kixel-ai/snek/compare/18f9c4901...snek-v0.4.0 --jq .status` (plus `63165055e`) returning `ahead` or `identical`

## Closes

- [#988](https://github.com/moq-dev/kodecs/issues/988)

## Related

- [kixel-ai/snek#819](https://github.com/kixel-ai/snek/issues/819) - per-crate `release = false` exclusions and semver feature-set selection (implemented by [kixel-ai/snek#859](https://github.com/kixel-ai/snek/pull/859) for `snek-v0.4.0`)
- [kixel-ai/snek#825](https://github.com/kixel-ai/snek/pull/825) - multi-root `crates = [...]` support in `snek`
- [kixel-ai/snek#761](https://github.com/kixel-ai/snek/issues/761) - support Rattle crates in several roots and hyphenated directories
- [kixel-ai/snek#832](https://github.com/kixel-ai/snek/pull/832) - opaque `Debug` impls on `mir2rs` handles
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - fail-closed MIR and materialized-Rust freshness checks
- [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md) - Stage 1 non-publishing `snek release plan` shadow CI gate built on `snek-v0.4.0`
