# [L] Audit build and CI cost

## Goal

Audit build, test, and CI cost across the repository, propose concrete reductions or plan follow-up quests for regressions, and update the baseline for the next run.

## Plan

Baselines from the third run (tree [522bf22](https://github.com/moq-dev/kodecs/commit/522bf2265e93e1360a74908e02d8f53516b29574), recorded Actions history from 2026-12-07 10:04 UTC through 2026-12-14 08:15 UTC). Compare like with like:

- Merge queue (`Merge queue / CI` on the self-hosted `public` runners): 106 jobs (74 on `azure-x64`, 16 on `azure-ci`, 6 on `desktop`, 6 on `fedora`, 4 on `nixos`), 4.14 runner-hours (down from 151 jobs and 7.8 runner-hours). Outcomes were 104 successes, 2 failures, and 0 cancellations: zero mbx `gc.auto` failures (down from 14) and zero out-of-disk failures (down from 2) after switching to the runners' shared remote mbx cache and job-boundary GC hooks ([moq-dev/kodecs#228](https://github.com/moq-dev/kodecs/pull/228), [moq-dev/kodecs#230](https://github.com/moq-dev/kodecs/pull/230)). The two failures on 2026-12-12 were a `/scratch` permissions rollout error (2 s) and a PR lint error (`#[allow]`, 5 s).
- `just ci` on `azure-x64` across the three eras after [quest.toml task caching](https://github.com/moq-dev/kodecs/pull/263):
  - Docs/quest-only groups skip Rust tasks and finish in 7-9 s (`quest-check` 0.6-0.9 s; 4 groups).
  - Sequential `cargo test` (`#55-#62`, 8 groups): step median 150 s (122-157 s), `just test` median 141.4 s (113.1-147.6 s).
  - `swole test` 0.1.x ([moq-dev/kodecs#281](https://github.com/moq-dev/kodecs/pull/281), `#64-#92`, 26 warm code groups): step median 71.5 s (61-138 s), `just test` median 61.1 s (52.6-127.0 s). Sandboxed batches replayed 263-477/477 from cache in 1.1-12.1 s; the unsandboxed host pass (`kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, and both harnesses) took 44.4-51.1 s.
  - `swole` 0.2.0 ([moq-dev/kodecs#316](https://github.com/moq-dev/kodecs/pull/316), `#94-#106`, 10 warm code groups excluding cold input fetches): step median 90.0 s (70-150 s), `just test` median 80.5 s (60.5-138.5 s). That +20 s regression is [kixel-ai/swole#378](https://github.com/kixel-ai/swole/issues/378) (`MBX_CARGO_SHIM_NOTE` in batch keys), which dropped sandboxed cache replay from ~100% to 0 of 14 runs (sandboxed pass rose from 1.1-12.1 s to 9.2-44.4 s). [moq-dev/kodecs#337](https://github.com/moq-dev/kodecs/pull/337) stages conformance vectors inside the workspace once `#378` lands (cutting warm `just test` on a 12-vCPU Linux guest on `desktop` from 41.7 s to 5.2 s in control; native `desktop` hits Ubuntu's userns restriction, [kixel-ai/dotfiles#1143](https://github.com/kixel-ai/dotfiles/issues/1143)).
- Verus regression and fix: before the Verus 0.2026.12.06 / Rust 1.100.1 upgrade ([moq-dev/kodecs#295](https://github.com/moq-dev/kodecs/pull/295)), `just verify` took a median of 1.2 s (0.8-2.8 s, 9 runs) on unchanged proofs. After `#295`, every `verify` run took 38.7-83.5 s (median 54.9 s, 9 runs) because `verus` emitted `# env-dep:VERUS_Z3_PATH=.../libexec/verus/./z3` in Cargo depinfo while `VERUS_Z3_PATH` was unset in Cargo's environment, forcing Cargo to re-verify all 2,368 `vstd` proofs on every run. This run sets `VERUS_Z3_PATH` in `nix/verus.nix`'s wrapper: on `desktop`, unchanged repeat `just verify` dropped from 22.35 s to 0.14 s (`0.00 s` Cargo) and a `kodecs-h264/verify/lib.rs` edit took 4.71 s (`4.28 s` Cargo, skipping `vstd`).
- Nix and binary caches: queue jobs building non-env derivations dropped from 32/54 (59%) to 10/106 (9.4%) — only 4/78 on `azure-x64` after `#209`, all pin bumps (`#209` minimal profile, `#281` swole 0.1.1, `#295` Verus 1.100.1, `#316` swole 0.2.0). On 2026-12-14, the cache publish workflow still waited on `cache-write` secrets (0 configured): `nix.moq.dev` and `nix.kixel.quest` held the 1.98.1 components (`nix.moq.dev` also held `quest-cli`), while no cache held the `rust-minimal-1.98.1` join, Verus, any 1.100.1 component or join, nightly 2026-11-22, `openh264-2.7.0`, or `cargo-swole-0.2.0`. The workflow shipped with OIDC in [moq-dev/kodecs#415](https://github.com/moq-dev/kodecs/pull/415). `rust-toolchain.toml` stays `1.98.1` (matching `moq-dev/moq`) while `nix/verus.nix` is `1.100.1`; once [rust-toolchain](/quest/m2/rust-toolchain.md) follows `moq-dev/moq` to `1.100.1`, both shells will share `rustc`, `cargo`, and `rust-std` unless `moq` skips to a newer release.
- Conformance inputs: 3 cold 101-archive fetches (~500 s each from ITU) across 106 runs — `azure-ci#1` initial run (700 s), new `azure-x64#2` slot (592 s, `dotfiles#1133`), and `azure-x64#1` after its ephemeral `/scratch` reset on 2026-12-14 (590 s).
- Hosted workflows compiling `cargo-swole-0.2.0` from source (65-78 Nix derivations, 1.5-2.8 min per job):
  - `Release / Plz` (102 successes, 1 failure, 3.07 hosted hours): averaged 108.5 s (median 87 s, max 199 s; up from 90 s), with ~115 s of the latest 117 s run spent compiling `cargo-swole-0.2.0`. This run adds `devShells.release` (retaining `mkShell`'s C toolchain and `cargo-semver-checks`, which release-plz needs for its API compatibility check, while omitting `swole` and dev-only tools), switches `.github/workflows/release.yml` to `.#release`, and removes `swole` from `interop`, `reference-build`, `reference`, and `vaapi` in `flake.nix`.
  - `Nightly` (`49173919434`, 2026-12-13): `Kani` (99-111 min) was removed in [moq-dev/kodecs#246](https://github.com/moq-dev/kodecs/pull/246). `Rust benchmarks` on `swole 0.2` completed in 36.5 min (single-tree after the swole bump; previously timed out at 60 min), including 108 s compiling `cargo-swole` during a cache-hit `Fetch inputs` step. Other scheduled jobs: Reference decoders 12.5 min (PR [#334](https://github.com/moq-dev/kodecs/pull/334) moves it to `public-async`), Miri 12.4 min, RTMP and SRT interop 4.4 min, Semver 2.6 min, Sanitizers 2.4 min (failing on PipeWire LSan, tracked in PR [#333](https://github.com/moq-dev/kodecs/pull/333)), V4L2 2.1 min, Windows 4.5 min (failing on ALSA non-Linux rustdoc, PR [#333](https://github.com/moq-dev/kodecs/pull/333); 8.4-9.5 min when passing). `setup-mbx` ([moq-dev/kodecs#261](https://github.com/moq-dev/kodecs/pull/261)) ran its first scheduled seeding pass with 3-8 transient Backblaze S3 lookup/upload failures per job.
  - `Fuzz`: expanded from 11 to 19 targets in [moq-dev/kodecs#286](https://github.com/moq-dev/kodecs/pull/286), rising from ~1.27 h/night to 3.12 h/night (187.2 min on 2026-12-13; 18 targets 6.5-8.8 min, `opus_encode` 34.0 min with its 1500 s budget), with every job spending ~2 min compiling `cargo-swole` (~38 min/night) and 17 non-Opus targets downloading Opus inputs. Filed hosted-ci-shells to move Nightly and Fuzz off `devShells.default` and gate `just fuzz`'s `fetch-builds`, and [kixel-ai/swole#381](https://github.com/kixel-ai/swole/issues/381) to publish `cargo-swole` to `nix.kixel.quest`.
- Published `.crate` sizes at 0.1.0 (first run): kodecs-opus 249 KiB, kodecs-nvenc 162 KiB, kodecs-rtmp 88 KiB, kodecs-h264 55 KiB, kodecs-v4l 53 KiB.

Check first:

- Query `gh api --paginate "repos/moq-dev/kodecs/actions/workflows/queue.yml/runs?created=YYYY-MM-DD..YYYY-MM-DD"` and check the job logs for `just verify` after the `VERUS_Z3_PATH` fix. Compare unchanged runs (1–2 s) and proof edits (5–8 s) separately.
- Query `gh api --paginate "repos/moq-dev/kodecs/actions/workflows/release.yml/runs?created=YYYY-MM-DD..YYYY-MM-DD"` and use the `Plz` job timings to check whether `.#release` reduces the average from 108.5 s to 25–35 s.
- Re-measure warm `just test` on `azure-x64` after [kixel-ai/swole#378](https://github.com/kixel-ai/swole/issues/378) and [stage-conformance-vectors](/quest/m1/stage-conformance-vectors.md) land, and check whether `[unoptimized + debuginfo]` in `swole 0.2` (starting on `#102`) adds avoidable link/test time compared to `debug = false`.
- Measure `Nightly` (`Reference decoders`, paired `Rust benchmarks`, and `setup-mbx` cache hit rate and B2 S3 remote failures on subsequent scheduled runs) and `Fuzz` after hosted-ci-shells lands. Separate hosted runs from [the jobs moved to Azure](https://github.com/moq-dev/kodecs/pull/334).
- Check Nix cache hit rates for `verus`, `1.100.1`, and `cargo-swole` after [kixel-ai/swole#381](https://github.com/kixel-ai/swole/issues/381) lands, and re-check `rust-toolchain.toml` vs `nix/verus.nix` pin alignment.

Rejected:

- An mbx or Actions cache in release.yml. It would save at most the 45 s substitution on a job nothing waits on, and restoring a cache into the job holding the publish credentials invites cache poisoning.
- A release shell without the C toolchain (`mkShellNoCC`): rustc links through `cc`. (`devShells.release` keeps `pkgs.mkShell`'s C toolchain while dropping `swole` and dev-only tools.)
- Excluding kodecs-nvenc's vendored headers from its package: they hold the package's only copy of NVIDIA's license notice, which covers the bindings generated from them.

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The run due
  on 2026-12-21 schedules the next for 2027-01-21. The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Scheduled

- 2026-12-21 - one week after the last run
