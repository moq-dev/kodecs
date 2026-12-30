# [M] Cache Rattle package verification and scope Release MIR proving

## Goal

Eliminate redundant Rattle proving and cold offline archive rebuilds across
`just ci`, `queue.yml`, and `release.yml` by making `[tests.rattle-package]` a
sound cached `workspace = "cargo"` task, scoping `release.yml`'s proving and
packaging strictly to unpublished or changed Rattle crates, and preserving
host-local MIR population, all fail-closed verification gates, and uncancelled
`Plz` publishing.

Non-goals: weakening or deleting offline `.crate` archive verification from
either the merge queue or `release.yml`; remote-caching `[tests.rattle]`
(which must populate host-local `~/.cache/snek/mir/` for downstream `build.rs`
calls); adding workflow-wide `cancel-in-progress: true` to `release.yml`; or
adding more CI runners as a substitute for fixing redundant work.

## Plan

Decided 2026-12-30 (triage, `/quest-import` of
[#917](https://github.com/moq-dev/kodecs/issues/917)):

- ✅ Make `[tests.rattle-package]` a sound cached `workspace = "cargo"` task in
  `quest.toml`, keep `[tests.rattle]` uncached (`cache = false`) while
  tightening its `paths` against pure non-Rattle crates, and split
  `release.yml`'s `release_scope` into separate `mir_crates` and
  `package_scope` outputs decoupled from `quest.toml` and `just/gate.just`.
  - Rejected: remote-caching `[tests.rattle]` — a cache hit would skip
    populating `~/.cache/snek/mir/` on the host, causing downstream Cargo
    `build.rs` (`snek fetch`) steps to fail with HTTP 404 on unpublished
    digests.
  - Rejected: adding workflow-wide `cancel-in-progress: true` on `release.yml`
    — can cancel an in-flight `Plz` crates.io publish or skip uploading MIR
    that a newer push still depends on.
  - Rejected: deleting `rattle-package` from `queue.yml` or `release.yml` —
    weakens fail-closed offline crates.io archive verification before landing
    or publishing.
  - Rejected: adding more `azure-x64` runners — does not fix the 22x–44x CPU
    blowup or the 34h/3d hosted `release.yml` burn.

### Verified root causes

- **Full-workspace `Release` proving on already-public or 1-crate pushes**:
  - `.github/workflows/release.yml:70-81` runs `just mir` (which proves all 14
    Rattle crates in `just/rattle.py:521-541`, ~546–877s) whenever
    `scope != 'unchanged'`, including `scope == 'changed'` where
    `snek upload --check` (`just/rattle.py:102-103`) already confirmed every
    MIR object is public.
  - When a 1-crate `.rt` push lands, `snek upload --check` returns nonzero and
    `release_scope` (`just/rattle.py:92-106`) degrades to `"full"`, which both
    proves all 14 Rattle crates and clears `QUEST_BASE` in
    `verify-rattle-package` (`.github/workflows/release.yml:95-100`), forcing a
    cold rebuild of all 13 publishable `.crate` archives.
- **Unrelated CI/quest edits triggering full 22-minute `Release` runs**:
  - `changed_paths()` (`just/rattle.py:61-74`) reads
    `quest.toml:27`'s `invalidate_all` (`Cargo.toml`, `Cargo.lock`, `justfile`,
    `just/gate.just`, `just/rattle.just`, `just/rattle.py`, `snek.toml`,
    `quest.toml`), so editing `quest.toml` or `just/gate.just` returns `None`
    and forces `release_scope` to `"full"`.
- **Uncached cold `rattle-package` on every `just ci` / merge-queue run**:
  - `[tests.rattle-package]` (`quest.toml:61-66`) sets `cache = false` because
    `just rattle-package` (`just/rattle.just:11-13`, `just/rattle.py:459-463`)
    selects crates implicitly from `QUEST_BASE` instead of `$QUEST_UNITS`.
  - `just/rattle.py:127-130,345-413` disables `mbx` (`MBX_DISABLE=1`,
    `RUSTC_WRAPPER=""`) and runs `cargo test --offline` in a fresh
    `CARGO_TARGET_DIR` inside `TemporaryDirectory`, rebuilding every affected
    crate and its local dependency closure cold on every single `just ci` and
    queue candidate (`Queue` 23–38 min/job, local `just ci` 200 CPU-h/48h).

### Implementation steps

1. **Make `[tests.rattle-package]` a sound cached `workspace = "cargo"` task**:
   - Update `just/rattle.just:11-13` (`rattle-package *crates:`) and
     `just/rattle.py:459-463` (`action == "package"`) to accept explicit crate
     names (from `$QUEST_UNITS`), retaining the `changed_crates(crates)` /
     `QUEST_BASE` fallback when invoked manually with no arguments.
   - When explicit crate names are passed, filter them to publishable Rattle
     crates and publishable Cargo dependents of Rattle crates (returning
     immediately with exit 0 if none match, e.g. for pure non-Rattle crates
     `kodecs-alsa`, `kodecs-mediacodec`, `kodecs-mediafoundation`,
     `kodecs-pipewire`, `kodecs-v4l`).
   - In `quest.toml:61-66`, configure `[tests.rattle-package]` with
     `workspace = "cargo"`, `cpu_features = true` (since packaged `cargo test
     --offline` runs host SIMD kernels), `run = "just rattle-package
     $QUEST_UNITS"`, explicit `inputs = ["just/rattle.just", "just/rattle.py",
     "snek.toml"]`, `exclude_units` for unpublished harnesses (`*-harness`,
     `kodecs-h264-reference`) and pure non-Rattle crates if cleaner than no-op
     invocations, and `[tests.rattle-package.unit_inputs]` mapping every
     `rbsp`-dependent Rattle crate (`kodecs-aac`, `kodecs-h264`, `kodecs-h265`,
     plus `kodecs-mpegts`/`kodecs-rtsp` if `#851` lands first) to
     `["rattle/rbsp/"]` (and any `inputs/` manifests read by packaged archive
     tests, if any).
   - Verify with `quest test --explain-key rattle-package` that every `.rt`,
     `.antt`, `.rs`, `Cargo.toml`, `snek.toml`, `mir/`, `rattle/rbsp/`, and
     `just/rattle.py` input is hashed into the cache key (and that `Cargo.toml`
     / `mir/` / `.rt` edits bust the key).
2. **Keep `[tests.rattle]` uncached and tighten its `paths`**:
   - Keep `cache = false` on `[tests.rattle]` (`quest.toml:45-58`) so
     unpublished MIR always populates host-local `~/.cache/snek/mir/` before
     Cargo `build.rs` runs.
   - Replace the broad `"kodecs-*/"` glob in `[tests.rattle]`'s `paths` with
     the Rattle crates and their Cargo consumers (`kodecs-vaapi`,
     `kodecs-nvenc`, `kodecs-videotoolbox`, `*-harness`,
     `kodecs-h264-reference`), excluding pure non-Rattle crates (`kodecs-alsa`,
     `kodecs-mediacodec`, `kodecs-mediafoundation`, `kodecs-pipewire`,
     `kodecs-v4l`) so changes confined to pure non-Rattle crates do not trigger
     `just rattle-check`.
3. **Split `release_scope` in `just/rattle.py` and `.github/workflows/release.yml`**:
   - Keep `changed_paths()` (`just/rattle.py:61-74`) untouched for the
     merge-queue gate (`built_crates()` and `proofs_changed()` need its `None`
     return on `invalidate_all` because Quest runs every Cargo task when
     `quest.toml` or `just/gate.just` changes). Add a separate Release-only
     path filter (e.g. `release_changed_paths()`, used by `release_scope` and
     Release's `rattle-package` invocation) that decouples `release.yml` from
     `quest.toml` and `just/gate.just`: only root `snek.toml`, `flake.nix`,
     `flake.lock`, `rust-toolchain.toml`, `nix/`, `just/rattle.*`, and
     `.github/workflows/release.yml` force a full release proof/package pass;
     `Cargo.toml`/`Cargo.lock` force full packaging (`package_scope = "full"`)
     without forcing 14-crate Rattle proving when MIR is already public.
   - Emit two outputs from `just mir scope`:
     - `mir_crates`: evaluate root/toolchain triggers **first** — root
       `snek.toml`, `flake.nix`/`flake.lock`, `rust-toolchain.toml`, `nix/`,
       `just/rattle.*`, or `.github/workflows/release.yml` changes always
       select `"all"` (winning over the `snek upload --check` public-MIR
       shortcut, because toolchain/prover changes must re-prove even when
       existing digests are public). Otherwise, if `snek upload --check`
       passes, `mir_crates` is empty (`""`); if it fails, `mir_crates` lists
       only the unpublished/changed Rattle crates (plus Rattle dependents whose
       digests changed since `.github/release-base.sh`). Teach `just mir`
       (`mir-check`) and `just mir upload` to accept explicit crate names so a
       1-crate `.rt` push proves only that crate (and its Rattle dependents)
       instead of all 14.
     - `package_scope`: `"unchanged"`, `"changed"` (keeping `QUEST_BASE` set to
       `needs.detect.outputs.base` even on 1-crate `.rt` pushes so
       `verify-rattle-package` packages only the affected crate closure via the
       Release-only path filter), or `"full"` (only on root
       `Cargo.toml`/`Cargo.lock`/toolchain/`just/rattle.*`/deleted `snek.toml`
       changes or when `.github/release-base.sh` finds no verified baseline).
   - In `.github/workflows/release.yml:70-83`, skip `just mir` and
     `just mir upload` whenever `mir_crates == ''`, while keeping
     `just mir verify` (`snek upload --check` + fresh-cache `snek fetch`)
     **unconditional** on every push so corrupt public objects or stale records
     are always caught before `Plz`. Check whether `snek upload --check` can
     report missing crates individually without `GET` 404 poisoning — if not,
     scope by changed Rattle files since `.github/release-base.sh` and file a
     focused upstream issue on `kixel-ai/snek` per `AGENTS.md`.
   - Keep `Plz`'s `concurrency: { group: release, queue: max }`
     (`.github/workflows/release.yml:112-116`) untouched.
4. **Verification**:
   - Run `quest test --explain-key rattle-package` across a Rattle crate, a
     `rbsp` edit, and a pure non-Rattle crate (`kodecs-alsa`).
   - Verify cold-vs-cached parity for `[tests.rattle-package]` and confirm an
     unpublished local `.rt`/MIR digest still populates `~/.cache/snek/mir/`
     via `[tests.rattle]` before downstream Cargo tasks run.
   - Add unit tests for the new `release_scope` (`mir_crates` + `package_scope`)
     matrix covering quest-only pushes, `quest.toml`/`just/gate.just` edits,
     Rust-only edits in a Rattle crate, 1-crate `.rt` edits, `rattle/rbsp`
     edits, and root `snek.toml` edits.
   - Run `nix develop --command just ci` and record before/after `Queue` and
     `Release` wall-time measurements in PR `## Validation`.

## Hosts

- linux - verify `quest test --explain-key`, cold-vs-cached parity, `just rattle-package`, and `just ci` on Linux

## Closes

- [#917](https://github.com/moq-dev/kodecs/issues/917)

## Related

- [mir-404-no-cache](/quest/m0/mir-404-no-cache.md) - avoids Cloudflare 404 edge-caching during MIR checks
- [nightly-mir-publication-race](/quest/m0/nightly-mir-publication-race.md) - gates Nightly/Fuzz while `Release` publishes MIR
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - also updates `just/rattle.py` and `quest.toml` Rattle gates
- [kixel-ai/snek#790](https://github.com/kixel-ai/snek/issues/790) - upstream `snek` CI CPU reduction tracking
