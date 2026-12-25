# [S] Cache fuzz builds with mbx, stagger fuzz cron, filter release.yml paths, and add dependabot cooldown

## Goal

Save ~16–18 hosted runner-hours per 30 days and eliminate the 07:00 UTC hosted-runner concurrency stampede by enabling `mbx` caching in `fuzz.yml` and `devShells.fuzz`, skipping unused RFC 8251 test vectors in `just fetch-builds`, staggering `fuzz.yml` off `nightly.yml`'s schedule, scoping `release.yml` to publishable crate paths, and adding the required 7-day cooldown to `.github/dependabot.yml` so `zizmor --offline .github` passes cleanly.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` CI speedup audit):

- ✅ Keep 27 per-target jobs in `.github/workflows/fuzz.yml` (preserving clean per-target failure/artifact reporting and ~7 min wall time) while adding `setup-mbx`, `devShells.fuzz`'s Cargo shim `shellHook`, `opus-testvectors` exclusion from `fetch-builds`, and staggering cron off `0 7 * * *` (rejected: consolidating into ~10–12 crate-grouped sequential jobs).

Empirical baseline:
- All 26 hosted `ubuntu-24.04-arm` fuzz jobs currently cold-compile `libfuzzer-sys` + workspace crates (~67 s/job = ~15 h/30d). Locally verified via `quest gate`, `cargo-fuzz` + `mbx` hits 25/25 artifacts (6.73 s cold → 0.71 s warm, **9.5x faster**).
- `just fetch-builds` omits `-e '^opus-testvectors'`, causing `opus_encode` and `opus_decode` fuzz jobs to download and unpack 44 MB of unused RFC 8251 vectors (~70–109 s/job); `kodecs-opus-harness/build.rs` only hashes the entry string from `inputs.txt`.
- Both `nightly.yml` (17 hosted jobs) and `fuzz.yml` (26 hosted jobs) fire at `0 7 * * *`, colliding on GitHub's 20-job concurrency cap (`Fuzz` p95 wait 384–689 s; `Rust benchmarks` shard wait 120–302 s).
- `release.yml` ran 343 times in 30 days (8.70 h hosted, 71.5 s p50), while 28.9% (110/381) of `main` commits touched no publishable crate, `Cargo.toml`, `Cargo.lock`, or `.release-plz.toml`. (Per `quest/m2/audit-cost.md`, keep `release.yml` free of `mbx`/Actions caches because it holds publish credentials.)
- `zizmor --offline .github` currently warns on `.github/dependabot.yml` missing a 7-day cooldown (`warning[dependabot-cooldown]`).

Implementation:

1. **Enable `mbx` in `devShells.fuzz` (`flake.nix`)**:
   - Add the same `mbx setup --status` `shellHook` used by `dev-shell` and `devShells.nightly` to `devShells.fuzz` so `cargo-fuzz`'s inner `cargo` resolves through the `mbx` shim.
2. **Wire `setup-mbx` and stagger schedule in `.github/workflows/fuzz.yml`**:
   - Change cron `"0 7 * * *"` → `"0 9 * * *"` (away from `nightly.yml`'s `0 7 * * *`).
   - Grant job-level `permissions: { contents: read, id-token: write }` on hosted jobs (or job-level matching `nightly.yml`'s `reference` job, keeping workflow-level `contents: read`), checkout with `fetch-depth: 0` and `filter: blob:none`, add pinned `kixel-ai/quest/.github/actions/setup-mbx@30239851d8b882026a69ec22d2e0c68ed79b5d22` (`auth: oidc`) guarded by `if: runner.environment != 'self-hosted'`, and wire the same self-hosted `jdx/mr-boxington-action` remote cache + shim setup used by `nightly.yml`'s `reference` job for `kernels` on `public-async`.
3. **Exclude unused `opus-testvectors` from `fetch-builds` (`justfile`)**:
   - Update `fetch-builds` (`grep -v -e '^h264-' -e '^clip-' -e '^source-' -e '^opus-testvectors' inputs.txt | just fetch -`), keeping `fetch-tests` unchanged so `just test` still stages the RFC 8251 vectors.
4. **Scope `.github/workflows/release.yml` trigger paths**:
   - Add `paths:` under `on.push` covering every publishable crate (`kodecs-alsa/**`, `kodecs-h264/**`, `kodecs-h265/**`, `kodecs-mpegts/**`, `kodecs-nvenc/**`, `kodecs-opus/**`, `kodecs-pipewire/**`, `kodecs-rtmp/**`, `kodecs-srt/**`, `kodecs-v4l/**`, `kodecs-vaapi/**`), `Cargo.toml`, `Cargo.lock`, `.release-plz.toml`, and `.github/workflows/release.yml` (adding `workflow_dispatch:` for manual recovery if desired). Do not add any cache to `release.yml`.
5. **Fix `.github/dependabot.yml` cooldown**:
   - Add `cooldown: { default-days: 7 }` to the `github-actions` update entry.
6. **Validation**:
   - Run `actionlint`, `zizmor --offline .github` (0 warnings), `nix develop --command just ci`, and test `nix develop .#fuzz --command bash -c 'command -v cargo'` plus a cached `cargo-fuzz build` via `quest gate` confirming `mbx` hits.

## Related

- [Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget](/quest/m0/nightly-ci-reliability-and-budget.md) - also edits `fuzz.yml` (`opus_encode` 300 s cap and weekly corpus minimization)
