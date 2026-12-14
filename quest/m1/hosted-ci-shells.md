# [S] Keep hosted Nightly and Fuzz workflows off the default Nix shell

## Goal

Hosted Linux jobs in `.github/workflows/nightly.yml` (`v4l2`, `miri`, `sanitize`, `semver`, `interop`, `reference`, and `bench`'s `Fetch inputs` step) and `.github/workflows/fuzz.yml` (all 19 targets) enter only the Nix shell they need instead of `devShells.default`, so they stop pulling in `swole` (65–78 derivations, 1.5–2.8 min per job — roughly 52 min/night across Nightly and Fuzz on 2026-12-13) and dev-only tools just to run `just`. Non-Opus fuzz targets (17 of 19) stop fetching `libopus-1.6.1` and `opus-testvectors` on every run.

Jobs [ci-public-async](/quest/m1/ci-public-async.md) moves to self-hosted runners (`reference` and the x86_64 fuzz targets) share those runners' Nix store, so the savings figure above shrinks by their share once it lands.

Non-goals: removing `swole` from `devShells.default` or `devShells.bench`, or changing `just test` / `just bench` locally.

## Plan

The 2026-12-14 cost audit moved `swole` out of `flake.nix`'s shared `dev-shell` helper (keeping it only on `devShells.default` and `devShells.bench`), added `devShells.release` (stable toolchain, `cc`, `just`, `release-plz`, `cargo-semver-checks`) for `release.yml`, and filed [kixel-ai/swole#381](https://github.com/kixel-ai/swole/issues/381) to publish `cargo-swole` to `nix.kixel.quest`. The `miri`, `sanitize`, `interop`, and `reference` recipes already enter their own shell with `nix develop .#<shell> --command`, so those jobs only need `just` to start them; jobs that run `cargo` themselves keep the dev shell's mbx `shellHook` and `jq` without `swole`:

- Add `devShells.just = pkgs.mkShellNoCC { packages = [ pkgs.just pkgs.curl ]; }` (`curl` for `just fetch`) and `devShells.ci = dev-shell [ ]` to `flake.nix`.
- In `.github/workflows/nightly.yml`, run `miri`, `sanitize`, `interop`, `reference`, and `bench`'s `Fetch inputs` step through `nix develop .#just --command just ...`, and `v4l2` and `semver` (which run `cargo` through mbx's shim, and `jq` for `semver`) through `.#ci`. Keep `bench`'s benchmark step on `.#bench`.
- In `.github/workflows/fuzz.yml`, run both steps through `.#ci`, since `just fuzz` builds its seeds with the outer shell's `cargo` before entering `.#fuzz`.
- Move `just fuzz`'s `fetch-builds` dependency into the recipe body so only `kodecs-opus-harness` targets (`opus_decode`, `opus_encode`) fetch `libopus-1.6.1` and `opus-testvectors`.
- Validate with `actionlint`, `nix develop --command just ci`, and a branch `workflow_dispatch` confirming the migrated `fuzz.yml` and `nightly.yml` jobs and steps (not `bench`'s benchmark step) build zero `cargo-swole` derivations and non-Opus fuzz jobs download zero Opus inputs.

## Related

- [Run async x86 Linux CI jobs on self-hosted public-async runners](/quest/m1/ci-public-async.md) - edits `nightly.yml` and `fuzz.yml` for x86_64 `public-async` placement
- [Publish kodecs's dev shells to nix.moq.dev](/quest/m0/nix-cache-publish.md) - caches the shells themselves on `nix.moq.dev`
- [Cache the Nightly's Miri and Sanitizers builds](/quest/m2/nightly-shell-cache.md) - wires mbx and `nix.moq.dev` caching for `.#nightly`
