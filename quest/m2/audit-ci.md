# [M] Audit scheduled CI and cold builds

## Goal

Audit scheduled CI workflows and cold builds across the repository, propose concrete reductions or fixes, and update the baseline for the next run.

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Gate `audit-ci` on the active Nightly and Nix-cache fixes rather than all of `m1` (rejected: keeping the `m1` milestone gate, which holds this audit behind multi-month codec work).

Baselines from the 2026-12-20 audit ([moq-dev/kodecs#422](https://github.com/moq-dev/kodecs/pull/422), tree [e361e290](https://github.com/moq-dev/kodecs/commit/e361e290), Actions history 2026-12-14 through 2026-12-20):

- `nix-cache.yml` and Nix binary caches (`nix.kixel.quest`, `nix.moq.dev`): live after [moq-dev/kodecs#415](https://github.com/moq-dev/kodecs/pull/415) and [moq-dev/kodecs#420](https://github.com/moq-dev/kodecs/pull/420). First publish (`50647730327`) uploaded 21 paths per arch (`ubuntu-24.04` 168 s, `ubuntu-24.04-arm` 139 s); repeat push (`50649893478`, `e361e290`) substituted 12 paths from `nix.kixel.quest` and pushed 0 (`ubuntu-24.04` 92 s, `ubuntu-24.04-arm` 71 s). Verified HTTP 200 on `https://nix.kixel.quest` for `rust-minimal-1.98.1`, `cargo-swole-0.2.0`, `rust-minimal-1.100.1`, and `verus-0.2026.12.06.d8ac11a` on both Linux architectures. Before this PR, `nix-cache.yml` ran on every push to `main` (~2.7–3.5 hosted min/push uploading 0 paths) and lacked a scheduled refresh for the 30-day CI cache expiry.
- `Nightly` (`50628842081`, 2026-12-20 on `27410bbf`, post-[#385](https://github.com/moq-dev/kodecs/pull/385), pre-[#415](https://github.com/moq-dev/kodecs/pull/415)):
  - All 7 test jobs passed (`Windows` 700 s, `Reference decoders` 436 s on `azure-x64-moq-dev-public-async-3`, `Miri` 400 s, `RTMP and SRT interop` 201 s, `Semver` 103 s, `Sanitizers` 68 s, `V4L2` 65 s). Zero S3/R2 errors across all jobs after `setup-mbx` (`v0.39.20`) moved `mbx-public` from Backblaze B2 onto Cloudflare R2 (`r2.cloudflarestorage.com`).
  - `mbx` hit rates: `RTMP and SRT interop` 94 hits / 2 misses, `Semver` 143 hits / 2 misses, `V4L2` 4 hits / 0 misses, `Rust benchmarks` 216 hits / 5 misses (6m 58s saved across both trees in ~21 s). `Windows` (`just ci` 620 s) was the first passing run after [#380](https://github.com/moq-dev/kodecs/pull/380) fixed ALSA non-Linux rustdoc: `clippy` got 127 hits / 66 misses and `doc` 79 hits / 18 misses, while `cargo test` seeded 1,019.5 MiB (`152 not looked up`, 3m 29s compile).
  - `Reference decoders` on `public-async` ran `actions/cache/restore` without `if: runner.environment != 'self-hosted'`, downloading 1.73 GB every night and failing `tar` on read-only `../../../.cache` (different workspace depth than hosted runners) before finding `~/.cache/kodecs` already present locally; it also pinned `jdx/mr-boxington-action` `v1.7.5` instead of `queue-build.yml`'s `v1.10.0`.
  - `Rust benchmarks` timed out at 60 min (cancelled at `[233/415]`) on 5 consecutive scheduled runs (`50070109589`–`50628842081`): `kodecs-h264-reference/benches/decode.rs` alone spent 53.6 min across 178 completed paired cases (`kodecs_packets` 17.0 m, `kodecs` 16.9 m, `openh264` 10.7 m for 40/46, `ffmpeg` 9.0 m). Its step also entered `devShells.default` instead of `.#just` before `just bench` entered `.#bench`.
- `Fuzz` (`50629301959`, 2026-12-20 on `27410bbf`, post-[#385](https://github.com/moq-dev/kodecs/pull/385), pre-[#415](https://github.com/moq-dev/kodecs/pull/415)): 133.2 min total (105.8 min hosted across 16 `ubuntu-24.04-arm` jobs, 27.4 min self-hosted across 3 `public-async` x86_64 jobs; down from 187.2 min before `#385`). 18/19 passed; `opus_encode` failed with a differential output-length mismatch on pre-[#401](https://github.com/moq-dev/kodecs/pull/401) `main` (`#401` landed two hours later fixing an `opus_encode` NaN-multiframe bug). Hosted ARM64 jobs each spent ~17–22 s downloading 310 paths of `.#ci` (stable 1.98.1 + PipeWire + dev tools) only to run `fuzz-seeds` (or nothing on the 5 targets without `fuzz-seeds.rs`), ~9–10 s unpacking uncached `nightly-2026-11-22`, and ~26–41 s cold-compiling the fuzz binary; `differential` and `h265_differential` each spent 56.4 s compiling `openh264-2.7.0` from source.
- `Release / Plz` (2026-12-14 through 2026-12-20): after `.#release` landed on 2026-12-14, 30/30 succeeded with job duration mean/median 63.5 s (42–93 s, 0.53 hosted hours total), down 58% from 151.1 s mean / 139.0 s median earlier on 2026-12-14. Post-`nix-cache` run `50649893469` substituted `rust-minimal-1.98.1` from `nix.kixel.quest` with zero non-env builds (27 s Nix + 20 s `release-plz`).
- `Queue` (2026-12-14 through 2026-12-20): 45/45 succeeded (1.94 runner-hours). Latest run `50649571457` confirmed the `VERUS_Z3_PATH` fix (`cargo verus verify` finished in 0.13 s; 54.7 s of the 55.9 s task wall time was waiting on `quest gate` behind `test`). Pre-`nix-cache` flake bumps (e.g. `50581030654`, 338 s) still compiled `cargo-swole-0.2.0` from source, now published to `nix.kixel.quest`.

Fixes applied in [moq-dev/kodecs#422](https://github.com/moq-dev/kodecs/pull/422):

- `.github/workflows/nightly.yml`: gated `Reference decoders`'s `actions/cache/restore` on `runner.environment != 'self-hosted'`, bumped its `jdx/mr-boxington-action` pin from `v1.7.5` to `v1.10.0` (matching `queue-build.yml`), and switched `Rust benchmarks` from `nix develop` to `nix develop .#just`.
- `justfile` and `.github/workflows/fuzz.yml`: ran `examples/fuzz-seeds.rs` under `.#fuzz` on Unix and switched `fuzz.yml`'s `Fuzz` and `Minimize corpus` steps from `.#ci` to `exec nix develop .#just`, dropping the 310-path `.#ci` download on all 16 hosted ARM64 fuzz jobs.
- `.github/workflows/nix-cache.yml`: scoped `on.push` to `flake.nix`, `flake.lock`, `nix/**`, `rust-toolchain.toml`, `quest.toml`, and `.github/workflows/nix-cache.yml`, and added a weekly `schedule` (`0 6 * * 1`) to refresh reused paths before the 30-day CI cache expiry.

In-flight work recorded (not modified here):

- [Cache the Nightly's Miri and Sanitizers builds](/quest/m2/nightly-shell-cache.md) ([moq-dev/kodecs#421](https://github.com/moq-dev/kodecs/pull/421)): adding `setup-mbx` OIDC caching to Nightly `miri`/`sanitize`, the `mbx` Cargo shim hook to `devShells.nightly`, and `devShells.nightly` to `[repo].cache`.
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) ([moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177)) and [moq-dev/kodecs#419](https://github.com/moq-dev/kodecs/issues/419): fitting the 415-case paired Nightly benchmark suite inside the 60-minute budget and letting `swole sim` run on H.264 decode benchmarks.
- [Stage conformance vectors inside the workspace](/quest/m1/stage-conformance-vectors.md) ([moq-dev/kodecs#337](https://github.com/moq-dev/kodecs/pull/337)) and [moq-dev/kodecs#365](https://github.com/moq-dev/kodecs/issues/365): bumping `swole` past 0.2.0 (picking up closed [kixel-ai/swole#378](https://github.com/kixel-ai/swole/issues/378) and [kixel-ai/swole#381](https://github.com/kixel-ai/swole/issues/381)) and sandboxing harness tests.
- [Align kodecs with MoQ's Rust 1.100 build toolchain](/quest/m2/rust-toolchain.md): waiting on `moq-dev/moq` to align `rust-toolchain.toml` (1.98.1) with `nix/verus.nix` (1.100.1).
- [Speed up the H.264 decoder](/quest/m2/kodecs-h264-decoder-speed.md) ([moq-dev/kodecs#418](https://github.com/moq-dev/kodecs/pull/418)): active decoder perf work.

Follow-up filed:

- [moq-dev/kodecs#424](https://github.com/moq-dev/kodecs/issues/424): add `devShells.fuzz` and `devShells.reference` (`openh264-2.7.0`) to `[repo].cache` once PR #421 lands.

Check first:

- Confirm `Nightly / Reference decoders` on `public-async` skips `actions/cache/restore`, runs `mr-boxington-action` `v1.10.0`, and substitutes `rust-minimal-1.98.1` from `nix.kixel.quest`.
- Confirm `Fuzz` hosted ARM64 jobs substitute only `.#just` + `.#fuzz` (dropping `.#ci`'s 310 paths, saving ~15–20 s/job), and confirm `opus_encode` passes on `main` after PR #401.
- Confirm `Nightly / Windows` `just test` hits `mbx` after the `50628842081` seeding run and drops below 11.7 min.
- Confirm `nix-cache.yml` skips non-flake pushes and refreshes reused paths cleanly on the Monday `06:00 UTC` schedule.
- After PR #421 lands, check `mbx` cache hit rates for Nightly `miri`/`sanitize` to decide whether hosted `fuzz.yml` jobs can also use `setup-mbx` for their ~26–41 s cold builds, and track [moq-dev/kodecs#424](https://github.com/moq-dev/kodecs/issues/424) for `devShells.fuzz` and `devShells.reference`.
- Re-check `Nightly / Rust benchmarks` timeout status against PR #177 and issue #419.

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Scheduled

- 2027-01-20 - one month after the last run
