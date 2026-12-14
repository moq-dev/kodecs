# [S] Keep hosted Nightly and Fuzz workflows off the default Nix shell

## Goal

Hosted Linux jobs in `.github/workflows/nightly.yml` (`v4l2`, `miri`, `sanitize`, `semver`, `interop`, `reference`, and `bench`'s `Fetch inputs` step) and `.github/workflows/fuzz.yml` (all 19 targets) enter only the Nix shell they need instead of `devShells.default`, so they stop pulling in `swole` (65–78 derivations, 1.5–2.8 min per job — roughly 52 min/night across Nightly and Fuzz on 2026-12-13) and dev-only tools just to run `just`. Non-Opus fuzz targets (17 of 19) stop fetching `libopus-1.6.1` and `opus-testvectors` on every run.

Non-goals: removing `swole` from `devShells.default` or `devShells.bench`, or changing `just test` / `just bench` locally.

## Plan

The 2026-12-14 cost audit moved `swole` out of `flake.nix`'s shared `dev-shell` helper (keeping it only on `devShells.default` and `devShells.bench`), added `devShells.release` for `release.yml`, and filed [kixel-ai/swole#381](https://github.com/kixel-ai/swole/issues/381) to publish `cargo-swole` to `nix.kixel.quest`. Even once `cargo-swole` is cached, hosted Nightly and Fuzz jobs should not download or build shells they do not use:

- Add `pkgs.just` (and `pkgs.curl` where needed for `just fetch`) to `devShells.nightly` and `devShells.fuzz` in `flake.nix`, and expose a `devShells.ci` (`dev-shell [ ]`, without `swole`) for jobs that need the stable Rust toolchain and `just` (`v4l2`, `semver`) plus `bench`'s `Fetch inputs` step (or a minimal fetch command with `just` + `curl`).
- Update `.github/workflows/nightly.yml` so `v4l2`, `semver`, and `bench`'s `Fetch inputs` step enter `.#ci`, `miri` and `sanitize` enter `.#nightly`, `interop` enters `.#interop`, and `reference` enters `.#reference`. Keep `bench`'s benchmark step on `.#bench`.
- Update `.github/workflows/fuzz.yml` so non-reference targets enter `.#fuzz` and `kodecs-h264-reference` targets (`differential`, `h265_differential`) enter a shell combining `.#reference` and `.#fuzz` (without `swole`).
- Update `justfile`'s `miri`, `sanitize`, `interop`, `reference`, and `fuzz` recipes to run directly when already inside their target shell (keeping `nix develop .#<shell> --command ...` when invoked from `devShells.default` locally).
- Move `just fuzz`'s `fetch-builds` call inside the recipe body so only `kodecs-opus-harness` targets (`opus_decode`, `opus_encode`) fetch `libopus-1.6.1` and `opus-testvectors`.
- Validate with `actionlint`, `nix develop --command just ci`, and a branch `workflow_dispatch` confirming hosted `fuzz.yml` and `nightly.yml` logs build zero `cargo-swole` derivations and non-Opus fuzz jobs download zero Opus inputs.

## Related

- [Run async x86 Linux CI jobs on self-hosted public-async runners](/quest/m1/ci-public-async.md) - edits `nightly.yml` and `fuzz.yml` for x86_64 `public-async` placement
- [Publish kodecs's dev shells to nix.moq.dev](/quest/m0/nix-cache-publish.md) - caches the shells themselves on `nix.moq.dev`
- [Cache the Nightly's Miri and Sanitizers builds](/quest/m2/nightly-shell-cache.md) - wires mbx and `nix.moq.dev` caching for `.#nightly`
