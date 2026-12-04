# [S] Keep the Nightly input cache bounded to the inputs in use

## Goal

The hosted Nightly jobs' cache of `just fetch` inputs holds one entry per OS,
saved by a single job and holding exactly the inputs the current manifests
name (`inputs.txt`, plus the bench baseline's on Linux), so a dropped input
leaves it and no run writes a duplicate entry. Repeated fetches on dev hosts
and the merge queue's runners keep restoring from `~/.cache/kodecs/<sha256>/`
unchanged, and a cold cache still downloads from a pinned URL, checks the
sha256, and fails on a missing or mismatched input.

Non-goals: a mirror or any new service for cold fetches, pruning
`~/.cache/kodecs` on dev hosts or queue runners (both decided below), which
inputs each recipe fetches (settled in
[#18](https://github.com/moq-dev/kodecs/pull/18): `just bench`, `just test`,
and `just reference` fetch everything, while `check`, `fix`, and `fuzz` go
through `fetch-builds`, which skips the `h264-*` archives), and fetching
inside builds or tests, which stay offline.

## Plan

Decided 2026-12-04 (maintainer, /quest-run): ✅ tighten what exists: one
Nightly cache entry per OS, saved by a single job and pruned to the current
inputs before saving, with no mirror and no new service (rejected: add a
mirror for cold misses, drop the quest). Cold misses stay at one download per
runner per input change.

Decided 2026-12-04 (maintainer, /quest-run): ✅ no mirror, so its location is
moot (rejected: GitHub release assets on moq-dev/kodecs, Nix fixed-output
derivations from nix.moq.dev, fedora's shared artifact cache).

Decided 2026-12-04 (maintainer, /quest-run): ✅ keep keying each input by its
sha256, as today (rejected: keying by URL).

Decided 2026-12-04 (maintainer, /quest-run): ✅ no pruning of
`~/.cache/kodecs` on dev hosts or queue runners (rejected: prune entries
unused for 30 days in `just fetch`). Inputs change rarely, and pruning to the
current manifest would delete entries other branches and bench baselines
still use.

Decided 2026-12-04 (maintainer, /quest-run): ✅ no `concurrency` group on
Nightly (rejected: a per-ref queue or lock that keeps pending runs, keeping
the per-ref group). The first-attempt gate below already stops older reruns
from publishing, and Actions' `concurrency` keeps one pending run, so a group
would let a dispatch or rerun cancel a pending scheduled Nightly and lose its
report. The remaining race, a manual dispatch overlapping the 07:00 scheduled
run, costs at most one extra cache upload that the next run deletes.

What already caches, measured 2026-12-04:

- **Dev hosts**: `just fetch` unpacks each input into
  `${XDG_CACHE_HOME:-~/.cache}/kodecs/<sha256>/` and skips any entry already
  there, so every worktree and branch on a host shares one copy, keyed by
  content (fedora holds 1.7 GB of it). A bench baseline's older manifest
  reuses the same entries.
- **Merge queue**: each `public` runner slot keeps its `HOME` between jobs
  (dotfiles `ci-slot/guest.nix`, `CacheDirectory = github-runner-home`), so
  `~/.cache/kodecs` persists. The last five queue builds before #18 landed
  (runs 47224574548 through 47251815919, on `nixos-moq-dev-public-1` and
  `-2`, `fedora-moq-dev-public-1`, and `desktop-moq-dev-public-1`) logged no
  `fetching` line. Each runner downloads a new input once: the first group on
  each runner after #18 downloads the 1.6 GB of ITU archives, which took 9
  minutes eight at a time in #18's own measurement.
- **Nightly**: the `bench`, `reference`, and `windows` jobs each run
  `actions/cache` on `~/.cache/kodecs`, keyed
  `inputs-<os>-<hashFiles(inputs.txt)>` with an `inputs-<os>-` restore key.
  Because a restore key seeds each new entry from the last, inputs the
  manifest dropped are saved again forever, and `bench` and `reference` race
  to save the Linux key, whichever finishes first deciding its contents.

Ruled out as cache machinery: mbx caches Cargo build outputs through its
shim and has no blob API, and fedora's shared artifact cache
(`/artifacts/<prefix>/<key>`, dotfiles `fedora/README.md`) is reachable only
from tailnet dev hosts: the public slots' egress table blocks it by design,
and hosted runners have no tailnet.

Implementation:

- Keep per-OS keys. A cross-OS entry would not restore where `just fetch`
  looks: `actions/cache` stores a path outside the workspace relative to it,
  so a Linux-saved `~/.cache/kodecs` unpacks on Windows to
  `D:\.cache\kodecs`, not `%USERPROFILE%\.cache\kodecs`.
- Split restore and save, as `fuzz.yml` does, but key the save on the input
  set, not the run: `inputs-v2-<os>-<hash>`, where `<hash>` hashes the
  sorted, deduplicated sha256 column of `inputs.txt` (on Linux, of
  `inputs.txt` and the bench baseline's manifest together). Keying on the
  set rather than the manifest files means a baseline catching up to an
  addition-only change keeps the key and uploads nothing, and a dropped input
  leaves once the baseline drops it too. Save only when the restore missed
  that exact key, so each change to the input set writes one entry per OS.
- The `v2` marks the new layout so no run gets an exact hit on an entry the
  current jobs saved, which would skip the first prune and save. Restore
  from the `inputs-v2-<os>-` prefix, then from the legacy `inputs-<os>-`
  prefix as a fallback.
- On Linux only `bench` saves, since only it knows the baseline manifest;
  `reference` only restores. `windows` saves the Windows entry. Before
  saving, delete each cache entry whose sha256 is not in the set the key
  hashes.
- Once the current key's entry exists on its ref (just saved, or an exact
  hit), the saving job deletes that OS's other `inputs-` entries on that ref
  created before it (`gh cache list` reports each entry's creation time;
  `gh cache delete` needs `actions: write` on that job alone), so a
  superseded entry leaves at once instead of after GitHub's 7-day idle
  eviction, and a cleanup a canceled run missed happens on the next run.
  Deleting only older entries means two overlapping runs with different
  keys cannot delete each other's entry: the newer one survives, and the
  next run removes it if it is stale.
- Only a run's first attempt (`github.run_attempt == 1`) saves or cleans up,
  so a rerun of an older Nightly, which keeps its original baseline, cannot
  republish an older snapshot and delete the newer one.
- Validation: dispatch Nightly twice on the branch; the second run's jobs
  log no `fetching` line, and `gh cache list --ref refs/heads/<branch>`
  shows one `inputs-` entry per OS. After landing, check the same on the
  first two scheduled runs.
