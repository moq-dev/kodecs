# [S] Configure release-plz to semver-check only default features

## Goal

`release-plz` checks only default features (matching `just semver`), so changes under `internals` and `fuzz` features no longer force breaking releases across the workspace while default-feature public breaks still fail.

## Plan

Decided 2026-12-25 (maintainer, `/quest-import` on [moq-dev/kodecs#513](https://github.com/moq-dev/kodecs/issues/513)):

- ✅ Upgrade `release-plz` to `0.5.0` and set `semver_check_features = [["default"]]` for the workspace so `release-plz` checks only default features like `just semver`, fixing both `internals` and the five crates' `fuzz` features without breaking releases, and remove the redundant `internals -> _internals` rename from [kodecs-h264-api-spike](/quest/m2/kodecs-h264-api-spike.md) (and the dropped `kodecs-opus` API spike) (rejected: keeping `_internals` rename on `release-plz 0.4.3`; doing both).

Context:

- `justfile`'s `semver` recipe (`justfile:440`) already passes `--default-features` to `cargo semver-checks check-release`; only `release-plz` checks all features (the issue's assumption that `just semver` also had the bug is inaccurate).
- `release-plz 0.5.0` (`src/config.rs:476-481`) adds `semver_check_features = [["default"]]`. The repo's Nix dev shells currently provide `release-plz 0.4.3`, which has no feature-selection option.
- Five published crates expose `fuzz = []` (`kodecs-mpegts`, `kodecs-pipewire`, `kodecs-rtmp`, `kodecs-srt`, `kodecs-vaapi`) alongside `kodecs-h264` and `kodecs-opus`'s `internals` feature, and `fuzz` has the same problem (`kodecs-srt`'s `fuzz` constants triggered breaking bumps in [moq-dev/kodecs#516](https://github.com/moq-dev/kodecs/pull/516), just as `internals` did in [moq-dev/kodecs#471](https://github.com/moq-dev/kodecs/pull/471)). Setting `semver_check_features = [["default"]]` at `[workspace]` fixes both `internals` and `fuzz` workspace-wide without any breaking release.

Changes:

1. **Upgrade `release-plz` to `0.5.0` in `flake.nix` / `flake.lock`**:
   - `.github/workflows/release.yml:65` runs `nix develop .#release --command just release` without pinning `release-plz` itself, so `flake.nix` is the sole version pin (`pkgs.release-plz` in `devShells.release` at `flake.nix:300`, and in `dev-shell` at `flake.nix:110` until `/quest/m2/dep-trim/nix-flake-and-shells.md` removes it from `dev-shell`).
   - `flake.nix:22` sets `nixpkgs.follows = "quest/nixpkgs"` (currently locked at `2026-12-01`, whereas `nixpkgs` took `release-plz 0.5.0` on `2026-12-04`). Prefer bumping the `quest` flake input (`nix flake update quest`) once `kixel-ai/quest`'s `nixpkgs` includes `release-plz >= 0.5.0` so `nixpkgs.follows = "quest/nixpkgs"` stays intact for shared `mbx` builds; if `quest`'s `nixpkgs` has not yet moved past `2026-12-04`, either update `quest`'s `nixpkgs` first or override `pkgs.release-plz` to `0.5.0` in `flake.nix` (shared by `devShells.release` and `dev-shell` if still present there) until `quest` catches up.
   - Verify `nix develop .#release --command release-plz --version` reports `>= 0.5.0`.
2. **Set `semver_check_features = [["default"]]` in `.release-plz.toml`**:
   - Under `[workspace]` in `.release-plz.toml`, add `semver_check_features = [["default"]]` with a brief comment noting that non-default features (`internals`, `fuzz`) carry no semver promise, matching `just semver`.
3. **Validate**:
   - Confirm `release-plz` accepts the updated `.release-plz.toml` and passes on the clean tree.
   - Verify with local uncommitted probe edits (reverted before commit) that:
     - a breaking change gated behind `internals` (e.g. in `kodecs-h264` or `kodecs-opus`) and a breaking change gated behind `fuzz` (e.g. in `kodecs-srt`) do **not** trigger a breaking semver bump from `release-plz`, and
     - a real breaking change to a default-feature public item **still** triggers `release-plz`'s semver check.
   - Run `nix develop --command just ci`.

## Closes

- [#513](https://github.com/moq-dev/kodecs/issues/513)
