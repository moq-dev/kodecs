# [S] Extract inline justfile bash recipes into shellcheck-linted scripts

## Goal

Extract `justfile`'s long inline bash recipes (`fetch`, `lint`, `semver`, `fuzz`, `vaapi`) into standalone scripts checked by `shellcheck` in `just lint`, keeping every recipe name, argument signature, Windows Git Bash compatibility, and `quest.toml` input tracking intact.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Modularize `justfile` (626 LOC; 28 commits in 200 and 37 high/medium review findings across 10 PRs) into standalone `shellcheck`-linted scripts (rejected: leaving all complex bash logic inline in `justfile`).

Implementation:

- Move the 40–90 line bash bodies of `fetch`, `lint`, `semver`, `fuzz`, and `vaapi` into small, focused executable scripts under `scripts/` (leaving thin 1–3 line forwarding recipes in `justfile`).
- Add `pkgs.shellcheck` to `dev-shell` in `flake.nix` and run `shellcheck` across `scripts/*.sh`, `.github/*.sh`, and `kodecs-*/**/*.sh` inside `just lint` (skipping cleanly on Windows if `shellcheck` is not pinned there, or pinning it if trivial; check `Nightly / Windows` workflow compatibility).
- Update `quest.toml`: add `scripts/` to `[repo].invalidate_all` (or the matching task `inputs`) so edits to extracted scripts invalidate the exact same `quest test` cache entries that `justfile` edits did.
- Verify `nix develop --command just ci`, `just semver`, and `just check` pass with zero shellcheck warnings and unchanged recipe behavior.
