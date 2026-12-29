# [M] Unify dual Rattle workspace layouts to top-level kodecs-* crates

## Goal

Move the last two publishable Cargo crates still sitting under `rattle/`
(`rattle/kodecs_h265` and `rattle/kodecs_yuv`, plus the split ghost directory
`kodecs-yuv/fuzz/`) into standard top-level `kodecs-h265/` and `kodecs-yuv/`
workspace directories—matching all 11 other Rattle Cargo crates—leaving only
Rattle-only non-Cargo library `rattle/rbsp` under `rattle/`, and delete all
dual-path special cases across `.github/workflows/fuzz.yml`,
`.github/fuzz-targets.sh`, `just/fuzz.just`, and `just/gate.just`.

Non-goals: moving `rattle/rbsp` (it is a Rattle-only library with no
`Cargo.toml`); modifying `snek` itself (file an upstream issue on
`kixel-ai/snek` for multi-root/hyphenated crate directories so
`just/rattle.py`'s temp-git staging can eventually be deleted too); changing
any crate's public API or MIR digests.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Unify all publishable Cargo packages under top-level `kodecs-*/` by moving
  `rattle/kodecs_h265` -> `kodecs-h265/` and merging `rattle/kodecs_yuv` +
  ghost `kodecs-yuv/` -> `kodecs-yuv/`, eliminating the split-directory
  special cases across CI and scripts (rejected: keeping 11 Cargo crates at
  top-level and 2 under `rattle/` with a ghost `kodecs-yuv/` fuzz stub).

1. **Move `rattle/kodecs_h265` -> `kodecs-h265/` and unify `kodecs-yuv/`**:
   - `git mv rattle/kodecs_h265 kodecs-h265`.
   - Merge `rattle/kodecs_yuv/*` into `kodecs-yuv/`, replacing the 6-line
     redirect `kodecs-yuv/README.md` with `rattle/kodecs_yuv/README.md` (adding
     the `just fuzz yuv_convert` / `yuv_scale` note), keeping
     `kodecs-yuv/fuzz/` in place (updating its `path = ".."` in
     `kodecs-yuv/fuzz/Cargo.toml`), and deleting empty `rattle/kodecs_yuv/`.
   - Note that `just/rattle.py:184-189` (`location()`) maps `kodecs-h265` ->
     `rattle/kodecs_h265` and `kodecs-yuv` -> `rattle/kodecs_yuv`, so the
     staged `snek` paths and `mir/sources.sha256` / `mir/rpkg.sha256` digests
     remain identical! Verify `just rattle-check` succeeds with zero MIR churn
     (or refresh `mir/` via `just rattle-prove` if `Cargo.toml` staging
     touches any hash).
2. **Update workspace manifests and path dependencies**:
   - Root `Cargo.toml`: update `members` and `default-members` from
     `"rattle/kodecs_h265"`, `"rattle/kodecs_yuv"` to `"kodecs-h265"`,
     `"kodecs-yuv"`.
   - Update path dependencies (`../rattle/kodecs_h265` -> `../kodecs-h265`,
     `../../rattle/kodecs_h265` -> `../../kodecs-h265`) across:
     `kodecs-mpegts/Cargo.toml`, `kodecs-vaapi/Cargo.toml`,
     `kodecs-nvenc/Cargo.toml`, `kodecs-h264-reference/Cargo.toml`,
     `demo/wasm/Cargo.toml`, and any newly landed `platform-hw-backends`
     crates.
   - Search the entire tree (`rg 'rattle/kodecs_(h265|yuv)'`) and update all
     hardcoded test/fuzz fixture paths—specifically `kodecs-vaapi`'s
     `include_bytes!` paths in `kodecs-vaapi/src/decode/h265/test.rs`,
     `kodecs-vaapi/src/decode/test.rs`, `kodecs-vaapi/src/decode/test/bounds.rs`,
     `kodecs-vaapi/src/fuzz.rs`, and `kodecs-vaapi/src/fuzz/test.rs`.
   - Update path triggers in `quest.toml` (`rattle/kodecs_h265/` ->
     `kodecs-h265/`), `just/demo.just:20-21` (`rattle/kodecs_h265/LICENSE*` ->
     `kodecs-h265/LICENSE*`), `README.md`, `llms.txt`, and `quest/` links
     (run `quest check`).
   - **Guard `just semver` across the directory rename**: `just semver` scans
     breaking commits with `git log "$tag..HEAD" -- "$dir"`, which would miss
     unreleased breaking commits made under `rattle/kodecs_h265/` (e.g. if
     [delete-compat-crutches](/quest/m2/delete-compat-crutches.md) lands before
     the next release). Either land this move right after a `kodecs-h265` and
     `kodecs-yuv` release with no unreleased breaking commits, or update
     `just semver` to also scan the crate's previous directory / commit history
     across renames.
3. **Delete dual-layout special cases in CI and scripts**:
   - `.github/workflows/fuzz.yml:64-79,137-150`: delete the `if: matrix.target != 'h265'`
     guard, delete the duplicate `Restore Rattle corpus` / `Save Rattle corpus`
     steps, and remove `rattle/*/fuzz/artifacts/` from `Preserve failure inputs`.
   - `.github/fuzz-targets.sh:6` and `just/fuzz.just:18`: remove the
     `rattle/*/fuzz/fuzz_targets/*.rs` glob branch.
   - `just/gate.just:121-124`: remove the `rattle/*/src/` doc-example glob.
   - File an upstream issue on `kixel-ai/snek` (if none exists) proposing
     native support for hyphenated / multi-root crate directories so
     `just/rattle.py`'s temp-git staging can also be retired.
4. **Verification**:
   - Run `nix develop --command just rattle-check`,
     `nix develop --command just ci --all`, `just rattle-package`,
     `nix develop .#demo --command just demo-build`, and
     `bash .github/fuzz-targets.sh` on Linux.

## Hosts

- linux - verify Rattle MIR digests, `just ci --all`, `just rattle-package`, `just demo-build`, and fuzz target discovery.

## Related

- [x86-64-avx2-and-nvenc-fuzzing](/quest/m1/x86-64-avx2-and-nvenc-fuzzing.md) - also edits `.github/workflows/fuzz.yml`
- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md) - builds on `kodecs-h265`
