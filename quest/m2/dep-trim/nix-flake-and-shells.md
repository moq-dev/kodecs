# [S] Deduplicate flake.lock inputs and move release tools out of shared dev-shell

## Goal

Shrink `flake.lock` from 19 to 18 nodes via `rust-overlay.follows = "quest/rust-overlay"` without busting `nix.kixel.quest` binary cache hits for `quest` or `cargo-swole`, and move `pkgs.release-plz` (121.3 MiB) and `pkgs.cargo-semver-checks` (79.0 MiB) out of shared `dev-shell` into `devShells.release` while keeping `just semver` working seamlessly both locally and in Nightly.

Non-goals: bumping `nixpkgs`, `quest`, `swole`, `rust-toolchain.toml`, or Verus; removing the `openh264` 2.7.0 override (still required while locked `nixpkgs` carries 2.6.0).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` dependency audit):

- ✅ Add cache-safe `.follows` (`rust-overlay.follows = "quest/rust-overlay"`, leaving `swole`'s own `quest` and `rust-overlay` un-overridden because `swole` derives `nixpkgs` from `quest/nixpkgs` and builds `cargo-swole` with it, so overriding `swole`'s `quest` would bust `nix.kixel.quest` cache hits at the next `quest`/`nixpkgs` bump) and move both `pkgs.release-plz` and `pkgs.cargo-semver-checks` out of shared `dev-shell` with `just semver` entering `.#release` (rejected: removing `release-plz` only; leaving `dev-shell` packages unchanged).

Implementation:

1. **Deduplicate root `rust-overlay` in `flake.nix` (`flake.nix:24-27`)**:
   - Replace the separate `rust-overlay` input with `rust-overlay.follows = "quest/rust-overlay";` (verified `quest`'s locked `rust-overlay` `3634862b` provides Rust `1.98.1`, `1.100.1`, and nightly `2026-11-22`, while leaving `quest`'s own inputs unchanged for `nix.kixel.quest` cache reuse).
   - Keep `swole`'s `quest` and `rust-overlay` inputs un-overridden so `cargo-swole` continues hitting `nix.kixel.quest` across future `quest`/`nixpkgs` bumps.
   - Refresh `flake.lock` without bumping upstream revs (`nix flake lock`) and confirm `flake.lock` drops from 19 to 18 nodes (`rust-overlay_2` removed) and `cargo-swole` + `quest` still substitute from `nix.kixel.quest` without building from source.
2. **Move `pkgs.release-plz` and `pkgs.cargo-semver-checks` out of shared `dev-shell`**:
   - Remove `pkgs.cargo-semver-checks` (`flake.nix:106`) and `pkgs.release-plz` (`flake.nix:110`) from `dev-shell`, trimming all 8 non-release shells (`default`, `ci`, `interop`, `reference-build`, `reference`, `bench`, `vaapi`, `pipewire-1_0`).
   - In `devShells.release` (`flake.nix:296-303`): add `pkgs.jq` (needed by `just semver`) and the `mbx` shim `shellHook` (so Nightly `semver` routes Cargo through `setup-mbx` while `release.yml`, which installs no `mbx`, stays a no-op).
   - In `justfile`'s `semver` recipe (`justfile:376`): when `cargo-semver-checks` is not on `PATH`, re-exec via `nix develop .#release --command just semver` (matching `just verify` and `just interop`), so local `nix develop --command just semver` keeps working transparently.
   - Update `.github/workflows/nightly.yml:162` (`semver` job) to `exec nix develop .#release --command just semver`.
3. **Verification**:
   - Evaluate all `devShells` (`default`, `ci`, `release`, `verus`, `fuzz`, `nightly`, `reference-build`, `reference`, `bench`, `vaapi`, `interop`, `pipewire-1_0`) and confirm `cargo-swole` and `quest` still substitute from `nix.kixel.quest` without rebuilding from source.
   - Run `nix develop .#release --command just semver`, `nix develop --command just ci`, and `actionlint` / `zizmor --offline .github` on `.github/workflows/nightly.yml`.
   - Report before/after `flake.lock` node count and `nix path-info -Sh` closure sizes for `devShells.default` and `devShells.ci` in PR `## Validation`.

## Hosts

- linux - evaluate Linux devShells, `nix.kixel.quest` substitution, and `just semver`

## Related

- [Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - also edits `flake.nix` `dev-shell`
- [Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell](/quest/m1/verus-direct-invocation.md) - sibling Nix/`quest.toml` shell cleanup
- [Configure release-plz to semver-check only default features](/quest/m1/release-plz-semver-features.md) - sibling `release-plz` / `cargo-semver-checks` work
