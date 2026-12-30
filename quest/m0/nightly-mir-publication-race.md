# [S] Gate Nightly and Fuzz on in-flight Release MIR publication

## Goal

Prevent scheduled `Nightly`, `Fuzz`, and `NVIDIA` runs on `main` from failing
with HTTP 404 (or poisoning `mir.moq.dev`'s Cloudflare 404 cache) when
triggered while a `Release` (`Publish proven MIR`) run for `github.sha` is
still uploading newly landed `.rpkg.zst` objects, while failing loud
immediately when no `Release` run is in flight for `github.sha`.

Non-goals: fixing the Cloudflare edge 404 cache rule itself (tracked in
[mir-404-no-cache](/quest/m0/mir-404-no-cache.md)), fixing `www.itu.int` TLS
download flakes in `reference` (tracked in
[reference](/quest/m0/red/reference.md)), or proving Rattle crates inside every
Nightly/Fuzz job.

## Plan

Decided 2026-12-30 (triage, `/quest-import` of
[#914](https://github.com/moq-dev/kodecs/issues/914)):

- ✅ Add a lightweight `mir-ready` gate job to `.github/workflows/nightly.yml`,
  `.github/workflows/fuzz.yml`, and `.github/workflows/nvidia.yml` that probes
  public MIR with `HEAD`-only `snek upload --check` and, only when unpublished
  digests exist and a `Release` run for `github.sha` is `queued`/`in_progress`,
  waits cleanly for its `Publish proven MIR` job before downstream jobs run
  `snek fetch`.
  - Rejected: closing `#914` as transient — every scheduled Nightly/Fuzz that
    fires inside the ~10-28 minute `Release` upload window hits the same race
    and also poisons `mir.moq.dev`'s edge 404 cache before `Release` uploads.
  - Rejected: folding into [mir-404-no-cache](/quest/m0/mir-404-no-cache.md) —
    even with Cloudflare 404 caching disabled, Nightly/Fuzz jobs that fetch
    before `Release` uploads still fail on a genuine pre-upload HTTP 404.
  - Rejected: running `just rattle-check` inside every Nightly/Fuzz job —
    Windows (`can_prove() == false`) cannot prove locally, every hosted Linux
    job would pay 10+ minutes of redundant proving, and `snek fetch` `GET`s
    would still race and poison `mir.moq.dev`.
  - Rejected: checking out an older `main` commit instead of `github.sha` —
    masks broken `Release` runs and desynchronizes `report-run.sh` /
    `bench-plan` baseline tracking from `github.sha`.

### Verified root cause

- In Nightly run `52774743321` (head `55b84abbe8`, fired `14:54:33Z`), 4 of 5
  failed jobs (`Windows`, `Reference decoders`, `Plan Rust benchmarks`, and
  `Semver`) failed on a genuine pre-upload HTTP 404 for `kodecs_h265`
  (`931e48c0...rpkg.zst`) while `Release` run `52773610926`'s `Publish proven
  MIR` job was still running (`14:48:32Z` -> `15:04:31Z`, uploading that object
  at `15:04:28Z`, 10 minutes after Nightly started).
- The 5th failed job (`Full Linux gate` `reference`) hit `www.itu.int` TLS EOF
  fetching unmirrored zips in `inputs/h265-conformance.txt` and is already
  tracked in [reference](/quest/m0/red/reference.md); the Semver findings
  (`RefUnwindSafe` and `kodecs-rtsp`) were already fixed/announced in `#845`
  and `#905`.
- Because `Nightly` jobs that build Rattle crates without proving locally
  (`windows`, `semver`, `reference`, `bench-plan`, `interop`, and `demo`),
  `.github/workflows/fuzz.yml` (`fuzz` matrix), and
  `.github/workflows/nvidia.yml` (`just nvidia` at `just/hw.just:37`, whose
  `kodecs-nvenc` dev-dependency `kodecs-h264-harness` pulls in `kodecs-h264`)
  invoke `build.rs` -> `snek fetch` without checking whether `Release` has
  finished publishing `github.sha`'s MIR, any Rattle landing near a cron tick
  breaks them. (By contrast, `v4l2` at `just/hw.just:10` and `sanitize` at
  `just/nightly.just:81-83` build only pure non-Rattle crates `kodecs-v4l`,
  `kodecs-pipewire`, and `kodecs-alsa`, and `gate` runs `just ci --all` whose
  `just rattle-check` proves unpublished crates locally on Linux.)

### Implementation steps

1. **Add a shared `mir-ready` gate job to `.github/workflows/nightly.yml`,
   `.github/workflows/fuzz.yml`, and `.github/workflows/nvidia.yml`**:
   - Give the job `permissions: { contents: read, actions: read }` (read-only,
     matching `.github/workflows/release.yml:17-18`).
   - Use a lightweight Linux runner (`ubuntu-latest` / `ubuntu-24.04-arm`) with
     pinned `snek` (or `nix develop .#release`) to check public MIR via
     `snek upload --check` (which uses `HEAD` requests and never poisons
     Cloudflare's `GET` 404 cache; note `just/rattle.py:workspace()` stages the
     mixed top-level `kodecs-*` + `rattle/` layout, so expose a small read-only
     `just mir check-public` or `just/rattle.py` action wrapping
     `snek upload --check` rather than invoking bare `snek` on the checkout).
   - Fast path: if `snek upload --check` exits `0`, succeed immediately (no
     waiting, ~15s).
   - Wait path: if `snek upload --check` exits nonzero, query
     `gh api "repos/$GITHUB_REPOSITORY/actions/workflows/release.yml/runs?head_sha=$GITHUB_SHA&per_page=20"`
     for a `Release` run on `github.sha` whose status is `queued`,
     `in_progress`, or `waiting` (or whose `Publish proven MIR` job is still
     active).
     - While such a `Release` run is active (bounded by a wall timeout, e.g.
       35 minutes matching `release.yml`'s 30-minute `mir` job timeout plus
       detect/queue slack), poll the `Publish proven MIR` job status until it
       completes, then re-run `snek upload --check` to confirm every digest is
       public before succeeding.
     - If no `Release` run is active for `github.sha` (e.g. `Release` failed,
       was cancelled, or never ran), or if `Publish proven MIR` fails, or if
       `snek upload --check` still fails after `Publish proven MIR` succeeds,
       fail loud immediately with the `Release` run URL and missing-MIR error.
   - Wire `needs: mir-ready` carefully by job role:
     - in `.github/workflows/nightly.yml`:
       - gate MIR-fetching jobs that cannot prove locally (`windows`, `semver`,
         `reference`, `bench-plan` — which `bench` and `bench-report` already
         chain off — `interop`, and `demo`) with normal `needs: mir-ready` so
         they wait for `Release` and fail fast if `mir-ready` fails;
       - give `gate` `needs: mir-ready` **with** `if: ${{ !cancelled() &&
         github.repository == 'moq-dev/kodecs' }}` so `gate` waits while
         `Release` is uploading (preventing `just rattle-check`'s `snek fetch`
         `GET`s from poisoning Cloudflare's 404 cache before upload) yet still
         runs and self-proves locally if `Release`/`mir-ready` fails;
       - leave `v4l2` and `sanitize` ungated (pure non-Rattle crates, zero
         `snek fetch`);
     - in `.github/workflows/fuzz.yml`: `fuzz` (`needs: [discover, mir-ready]`
       or inside `discover`);
     - in `.github/workflows/nvidia.yml`: `nvidia` (note `vaapi.yml` is
       currently `workflow_dispatch`-only, not scheduled).
   - Guard against `workflow_dispatch` on non-`main` refs if needed (only
     block on `Release` when `github.ref == 'refs/heads/main'`, or let
     `snek upload --check` pass/fail clearly on manual dispatches).
2. **Validate**:
   - Run `nix develop --command just lint` (verifies `report.yml`, workflow
     schema, and `zizmor`/invariant checks) and `nix develop --command just ci`.
   - Test the helper script locally against simulated `snek upload --check`
     outcomes (public-ready fast path, in-flight `Release` wait-then-ready,
     failed/absent `Release` fail-loud, and timeout fail-loud).

## Closes

- [#914](https://github.com/moq-dev/kodecs/issues/914)

## Related

- [#912](https://github.com/moq-dev/kodecs/issues/912) - live `report-run.sh` Nightly tracker that auto-closes on green Nightly
- [reference](/quest/m0/red/reference.md) - separate `www.itu.int` TLS download failure from Nightly run `52774743321`
- [mir-404-no-cache](/quest/m0/mir-404-no-cache.md) - Cloudflare Cache Rule stopping 404 edge caching on `mir.moq.dev`
- [rattle-ci-scoping-and-caching](/quest/m0/rattle-ci-scoping-and-caching.md) - shrinks `Release` proving and packaging duration so the race window narrows too
