# [S] Split unprivileged package verification and add SLSA crate attestations in release.yml

## Goal

Harden `.github/workflows/release.yml` so `cargo package`, `cargo-semver-checks`, and all build scripts/proc macros run in an unprivileged job without crates.io OIDC (`id-token: write`) or GitHub App credentials, bound every release job with an explicit `timeout-minutes`, and sign SLSA v1 build-provenance attestations (`actions/attest`) for every `.crate` archive published to crates.io.

Non-goals: changing crate versioning rules in `.release-plz.toml`, replacing crates.io Trusted Publishing, or migrating existing crates to binary releases.

## Plan

Decided 2026-12-26 (maintainer, PR #650):

- ✅ Sign SLSA v1 `.crate` attestations via `actions/attest` (`attestations: write`) alongside the privilege split (rejected: privilege split alone without attestations).
- ✅ Compute `release-plz` version bumps and changelogs (including `cargo-semver-checks`) in a separate unprivileged `plan-pr` job after `release` publishes, and pass the computed diff/metadata artifact to `release-pr` so zero compilation, build scripts, or proc macros run beside App credentials while unannounced breaking API changes still bump versions automatically without stalling publishing or generating bogus release PRs after a release merge (rejected: computing bumps before `release` publishes; failing `verify` on `just semver` and blocking all releases; leaving semver checks to Nightly only).
- ✅ Run `release-pr` as a separate job in `release.yml` after `plan-pr` (keeping `environment: publish` without `id-token: write` and applying `plan-pr`'s bump artifact) so release PRs stay instant on every `main` merge without exposing OIDC or running builds beside App credentials (rejected: delaying release PR refreshes to a daily scheduled workflow).

- **Four-job privilege separation (`verify` → `release` → `plan-pr` → `release-pr`)**:
  - **`verify` job** (no `environment: publish`, `permissions: { contents: read }`, `timeout-minutes: 30`): checks out the release commit, enters `nix develop .#release`, queries the crates.io sparse index for workspace crate versions not yet published (following `moq-dev/moq`'s `sh/rs/verify-packages.py`), and runs `cargo package --locked` across all unpublished crate versions together (failing closed on registry errors).
  - **`release` job** (`needs: verify`, `environment: publish`, `timeout-minutes: 45`, `permissions: { contents: read, id-token: write, attestations: write }`): runs `release-plz release --no-verify` only (never `release-pr` and never `cargo-semver-checks`, so no build scripts or proc macros run alongside the OIDC publish token or GitHub App credentials, matching `moq-dev/moq`'s `release-rs.yml` and `kixel-ai/klaw`'s `release.yml`).
  - **`plan-pr` job** (`needs: release`, no `environment: publish`, `permissions: { contents: read }`, no `id-token: write`, `timeout-minutes: 30`): runs after `release` finishes publishing so newly published versions are already live on crates.io and `release-plz` never re-proposes just-published crates or stalls publishing on a `cargo-semver-checks` / `cargo update` error. Runs `release-plz update` (with `cargo-semver-checks` enabled, matching `.release-plz.toml`'s `semver_check_features = [["default"]]`) and exports only the validated bump patch/file set (restricted to `Cargo.toml`, `Cargo.lock`, `kodecs-*/Cargo.toml`, and `kodecs-*/CHANGELOG.md`) plus the release PR title/body metadata as an artifact.
  - **`release-pr` job** (`needs: plan-pr`, `environment: publish` so `APP_CLIENT_ID` and `APP_PRIVATE_KEY` stay protected as main-only environment secrets, **without** `id-token: write` so no crates.io OIDC token can be minted, `permissions: { contents: read }`, `timeout-minutes: 15`): mints a GitHub App token scoped to `contents: write` and `pull-requests: write`, downloads `plan-pr`'s bump artifact, validates that only expected manifest/lockfile/changelog paths are touched, pushes the release branch, and opens or refreshes the `release-plz` PR (skipping `cargo` / `release-plz` compilation entirely so zero build scripts or proc macros execute beside the App credentials).
- **SLSA v1 `.crate` provenance attestations**:
  - Stage the `.crate` archives published during `release` (verified against the crates.io sparse index checksums, following `kixel-ai/rind`'s `sh/crate-provenance.sh` and `release.yml`), write a SLSA v1 provenance predicate describing the source commit and published archive digests, and sign them via `actions/attest@<40-char-sha>` (`predicate-type: https://slsa.dev/provenance/v1`).
  - Run the attestation step even after a partial multi-crate publish failure (`if: !cancelled() && (steps.publish.outcome == 'success' || steps.publish.outcome == 'failure')`) and fail loudly if any published crate lacks a verified attestation subject.
- **Operational & lint hardening**:
  - Pin every action in `.github/workflows/release.yml` to a 40-character commit SHA with a version comment matching Dependabot's `github-actions` group.
  - Add unit/shell tests for the unpublished-crate discovery, bump-artifact path allowlist check, and provenance predicate helper (mirroring `.github/report-run.test/test.sh`), and verify with `actionlint` and `nix develop --command just ci`.

## Related

- [Add deny.toml, wire cargo-deny in CI and Nightly, and fix tarball license and exclude gaps](/quest/m1/supply-chain-deny-and-tarball-licenses.md) - sibling supply-chain hardening quest in `m1`
- [Audit dependencies](/quest/m2/audit-deps.md) - monthly dependency and workflow SHA pin audit
