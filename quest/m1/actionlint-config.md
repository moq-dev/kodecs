# [XS] Configure actionlint for self-hosted runner labels and report concurrency

## Goal

Running `nix shell nixpkgs#actionlint --command actionlint` across the entire
repository exits 0 cleanly without changing any workflow's runner selection or
concurrency behavior.

Non-goals: adding `actionlint` to `flake.nix` or `just lint`; changing
`.github/workflows/queue-build.yml`'s `public` runner selection or
`.github/workflows/report.yml`'s `concurrency.queue: max`.

## Plan

Imported from [#632](https://github.com/moq-dev/kodecs/issues/632).

Decided 2026-12-26 (`/quest-import` triage of
[#632](https://github.com/moq-dev/kodecs/issues/632)):

- ✅ Add `.github/actionlint.yaml` registering the repository's self-hosted
  runner labels and ignoring `report.yml`'s `concurrency.queue` syntax diagnostic
  with a path-scoped rule (since `rhysd/actionlint` `v1.7.12` is still the
  latest upstream release and does not yet recognize `concurrency.queue: max`)
  (rejected: removing `queue: max` from `report.yml`, which would drop queued
  failure reports; adding an alternate workflow linter to `flake.nix`).

Implementation:

1. **Create `.github/actionlint.yaml`**:
   - Configure `self-hosted-runner.labels` covering the repository's custom
     self-hosted runner labels across `.github/workflows/*.yml`:
     - `public` (`.github/workflows/queue-build.yml:33,57`)
     - `public-async` (`.github/workflows/fuzz.yml:40`, `.github/workflows/nightly.yml:171`)
     - `public-nvidia` and `nixos` (`.github/workflows/nvidia.yml:13`)
     - `public-vaapi` and `desktop` (`.github/workflows/vaapi.yml:13`)
     - `fedora` (`.github/workflows/queue-build.yml:21,33` canary `inputs.host`)
   - Add a narrowly scoped `paths` ignore for `.github/workflows/report.yml`
     matching only `'unexpected key "queue" for "concurrency" section'` (with a
     brief comment noting to drop the ignore once upstream `actionlint` supports
     GitHub Actions' `concurrency.queue: max`).
2. **Verification**:
   - Run `nix shell nixpkgs#actionlint --command actionlint` repo-wide and
     confirm it exits 0 with zero diagnostics.
   - Verify a deliberate invalid key or unknown label in a test check is still
     flagged (confirming the `paths` ignore stays scoped strictly to
     `report.yml`'s `concurrency.queue` diagnostic).
   - Run `nix develop --command just ci` (covers `just lint` and
     `.github/report-run.test/test.sh`).

## Hosts

- linux - `just ci` and `nix shell nixpkgs#actionlint` run on Linux

## Closes

- [#632](https://github.com/moq-dev/kodecs/issues/632)
