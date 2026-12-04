# [S] Keep the Nightly input cache bounded to the inputs in use

## Goal

The hosted Nightly jobs' cache of `just fetch` inputs holds one copy per OS
of exactly the inputs the current manifests name (`inputs.txt`, plus the
bench baseline's), saved once per manifest change, so a dropped input leaves
it and no run writes a duplicate entry. Repeated fetches on dev hosts and the
merge queue's runners keep restoring from `~/.cache/kodecs/<sha256>/`, and a
cold cache still downloads from a pinned URL, checks the sha256, and fails
on a missing or mismatched input.

This is the recommended scope. The scope question in `## Waiting` may widen
the Goal to "a cold fetch does not depend on the origins" (a mirror), or drop
the quest; the agent rewrites the Goal to the maintainer's pick before
starting.

Non-goals: which inputs each recipe fetches (settled in
[#18](https://github.com/moq-dev/kodecs/pull/18): at its head `0815eb1`,
`just bench`, `just test`, and `just reference` fetch everything, while
`check`, `fix`, and `fuzz` go through `fetch-builds`, which skips the
`h264-*` archives), and fetching inside builds or tests, which stay offline.

## Plan

What already caches, measured 2026-12-04:

- **Dev hosts**: `just fetch` unpacks each input into
  `${XDG_CACHE_HOME:-~/.cache}/kodecs/<sha256>/` and skips any entry already
  there, so every worktree and branch on a host shares one copy, keyed by
  content (fedora holds 1.7 GB of it). A bench baseline's older manifest
  reuses the same entries.
- **Merge queue**: each `public` runner slot keeps its `HOME` between jobs
  (dotfiles `ci-slot/guest.nix`, `CacheDirectory = github-runner-home`), so
  `~/.cache/kodecs` persists. The last five queue builds (runs 47224574548
  through 47251815919, on `nixos-moq-dev-public-1` and `-2`,
  `fedora-moq-dev-public-1`, and `desktop-moq-dev-public-1`) logged no
  `fetching` line. Each runner downloads a new input once: after #18 lands,
  the first group on each of the four runners downloads the 1.6 GB of ITU
  archives, which took 9 minutes eight at a time in #18's own measurement.
- **Nightly**: #18 adds an `actions/cache` step on `~/.cache/kodecs` to the
  `bench`, `reference`, and `windows` jobs, keyed
  `inputs-<os>-<hashFiles(inputs.txt)>` with an `inputs-<os>-` restore key.

What is left, so the scope question below decides how much of it to do:

- Because a restore key seeds each new hosted entry from the last, inputs
  the manifest dropped are saved again forever, and the three jobs race to
  save one key, whichever finishes first deciding its contents.
- A cold cache (a new or rebuilt runner, a new dev host, an evicted hosted
  entry) depends on downloads.xiph.org, opus-codec.org, and the ITU being up
  and fast; an outage fails `just ci` on that runner.
- No one prunes `~/.cache/kodecs` on hosts or runners.

Ruled out as cache machinery: mbx caches Cargo build outputs through its
shim and has no blob API, and fedora's shared artifact cache
(`/artifacts/<prefix>/<key>`, dotfiles `fedora/README.md`) is reachable only
from tailnet dev hosts: the public slots' egress table blocks it by design,
and hosted runners have no tailnet.

Keying: recommended to stay content-addressed by the manifest's sha256, as
today; the keying question below confirms it.

If the maintainer picks "Tighten what exists":

- Agent: keep per-OS keys. A cross-OS entry would not restore where
  `just fetch` looks: `actions/cache` stores a path outside the workspace
  relative to it, so a Linux-saved `~/.cache/kodecs` unpacks on Windows to
  `D:\.cache\kodecs`, not `%USERPROFILE%\.cache\kodecs`.
- Agent: split restore and save, as `fuzz.yml` does, but key the save
  `inputs-<os>-<hashFiles(inputs.txt)>` (not fuzz.yml's per-run key;
  `bench` appends its baseline manifest's hash, so a dropped input leaves
  once the baseline drops it too) and save only when the restore missed that
  exact key, so each manifest change writes one entry per OS.
- Agent: on Linux only `bench` saves, since only it knows the baseline
  manifest; `reference` only restores. `windows` saves the Windows entry.
  Before saving, delete each cache entry whose sha256 is in neither
  `inputs.txt` nor (for `bench`) the baseline's manifest.
- Validation: dispatch Nightly twice on the branch; the second run's jobs
  log no `fetching` line, and `gh cache list --ref refs/heads/<branch>`
  shows one `inputs-` entry per OS. After landing, check the same on the
  first two scheduled runs.

If the maintainer picks "Add a mirror", the location question below decides
where, and the quest grows to [M]: the manifest's URL column names the
mirror, with the origin URL kept beside it for provenance, and a recipe
uploads a new input to the mirror before its manifest line lands.

## Waiting

- Maintainer: How far should input caching go? Dev hosts and the merge queue already restore every input from `~/.cache/kodecs/<sha256>` (the last five queue builds, on four runners, downloaded nothing), and #18 adds Nightly `actions/cache` steps. What remains is cold misses (about 9 minutes per new runner or host for the ITU archives, and a failed `just ci` there if an origin is down) and hosted-cache hygiene (dropped inputs never leave, and three jobs race to save one key).
  - Tighten what exists (Recommended) - one hosted entry per OS, saved by one job and pruned to the manifests before saving; no new service. Cold misses happen once per runner per input change, which costs less than running a mirror.
  - Add a mirror for cold misses - removes the dependency on xiph, opus-codec.org, and the ITU at cold start and makes a cold fetch fast, but adds an upload step to every new input and a store to keep.
  - Drop the quest - #18's caches plus the runners' persistent `HOME` already cover repeated fetches; accept one copy per OS and stale entries.
- Maintainer: If inputs get a mirror, where should it live? It must reach the public queue runners, hosted Nightly runners, and native Windows, and the H.264 archives are ITU-T H.264.1 conformance streams whose redistribution terms need checking before any public copy.
  - GitHub release assets on moq-dev/kodecs (Recommended) - reachable from every environment over GitHub's CDN, named by sha256, no new service; needs the ITU's terms to allow redistribution (xiph's and the RFC 8251 vectors' BSD terms do), else keep the ITU archives on their origin.
  - Nix fixed-output derivations substituted from nix.moq.dev - reuses the binary cache, but reverses the maintainer's 2026-12-01 decision in [#35](https://github.com/moq-dev/kodecs/pull/35) to move inputs out of Nix so Windows runs the same pipeline, and Windows would still download from the origin.
  - fedora's shared artifact cache (`kodecs/` prefix) - existing machinery, but only tailnet dev hosts can read it, so it misses the queue runners and Nightly, where cold misses cost the most.
- Maintainer: Should the cache stay keyed by each input's sha256? It is today (`~/.cache/kodecs/<sha256>/`, and the hosted key hashes `inputs.txt`); the Plan assumes it stays.
  - Content hash (Recommended) - an entry survives a URL or mirror change, two manifests (head and a bench baseline) share entries, and a file changed in place at its URL fails the hash instead of being served stale.
  - URL - readable names, but a moved URL downloads again and the URL alone cannot tell that the bytes changed.
- Maintainer: Should anything prune `~/.cache/kodecs` on dev hosts and queue runners? Entries are never removed, but inputs change rarely (1.7 GB on fedora today).
  - No pruning (Recommended) - one directory per input version, and pruning to the current manifest would delete entries other branches and bench baselines still use.
  - Prune by age in `just fetch` - touch each entry it uses and delete those unused for 30 days; bounded, at the cost of a re-download for a long-idle branch.

## Required

- [H.264 harness](/quest/m1/kodecs-h264/harness.md) - #18 adds the 1.6 GB of ITU archives and the Nightly `actions/cache` steps this tightens
