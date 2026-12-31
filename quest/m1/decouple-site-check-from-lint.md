# [S] Move site/check.py out of just lint into just site-test

## Goal

Decouple `kodecs.kixel.me` marketing-page assertions (`site/check.py`) from the
fast merge-queue `just lint` gate so editing crates, tuning
`scripts/size-budgets.json`, or refactoring `kodecs-opus/src/silk.rt` does not
block core codec PRs, while keeping `site/check.py` enforced by `just site-test`
(which runs before every deploy in `.github/workflows/site.yml` and daily in
`.github/workflows/nightly.yml`).

Non-goals: deleting `site/check.py` or relaxing any of its checks; removing
`just site-test` from `site.yml` or `nightly.yml`.

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` 24h audit):

- ✅ Move `site/check.py` out of `just lint` into `just site-test` / `site.yml`
  so marketing-page HTML, CSS `--side` geometry, and `silk.rt` snippet checks
  gate site deploys and Nightly rather than every merge-queue codec PR
  (rejected: keeping `site/check.py` in `just lint` with reduced checks;
  keeping `site/check.py` in `just lint` unchanged).

1. **Move `python site/check.py` from `just lint` to `just site-test`**:
   - Remove `python site/check.py` from `just/gate.just:196`.
   - Run `python site/check.py` inside `site-test` in `just/site.just:16`
     (before `bun demo/tests/site.js` so drift fails fast in `site.yml` and
     Nightly).
   - Replace `"site/"` with `"site/wasm/"` and remove `"scripts/size-budgets.json"`
     from `[tests.lint].paths` in `quest.toml:87`: `just/invariants.py` scans
     every tracked `Cargo.toml` and `.rs` file (including `site/wasm/Cargo.toml`
     and `site/wasm/src/lib.rs` for MoQ dependencies and bare `#[ignore]`), so
     `site/wasm/` must remain a lint input while `site/public/` and
     `scripts/size-budgets.json` no longer trigger `just lint`.
   - Confirm `.github/workflows/site.yml:6-14` triggers when relevant inputs
     change (or verify `nightly.yml:347` catches size-budget / README /
     `silk.rt` drift between releases) and update doc comments in
     `just/site.just:14`, `site/check.py:1`, and `README.md:141-143` so they
     name `just site-test` rather than `just lint`.
2. **Verification**:
   - Run `nix develop --command just lint` and verify a scratch edit to
     `site/public/index.html` no longer triggers or fails `just lint`, while
     `nix develop .#demo --command just site-test` catches it immediately.
   - Run `nix develop --command just ci` and
     `nix develop .#demo --command just site-test`.

## Hosts

- linux - run `just ci` and `nix develop .#demo --command just site-test`.
