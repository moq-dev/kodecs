# [S] Restore fetched inputs from a cache wherever just fetch runs

## Goal

Once an input in `inputs.txt` has been downloaded, later `just fetch` runs
restore it from a cache instead of its origin, on dev hosts, the merge
queue's runners, and the hosted Nightly jobs (`bench`, `reference`,
`windows`). A cold cache still downloads from a pinned URL and checks the
sha256, and a missing or mismatched input still fails the run.

Non-goals: which inputs each recipe fetches (settled in
[#18](https://github.com/moq-dev/kodecs/pull/18): `just bench` and
`just test` fetch everything, `check`, `fix`, and `fuzz` skip the `h264-*`
archives), and fetching inside builds or tests, which stay offline.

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
  that is the first group on each of the four runners spending about
  9 minutes on the 1.6 GB of ITU archives (the ITU serves about 0.6 MB/s per
  connection, and `just fetch` opens eight).
- **Nightly**: #18 adds an `actions/cache` step on `~/.cache/kodecs` to the
  `bench`, `reference`, and `windows` jobs, keyed
  `inputs-<os>-<hashFiles(inputs.txt)>` with an `inputs-<os>-` restore key.

What is left, so the scope question below decides how much of it to do:

- The hosted cache stores Linux and Windows copies of the same 1.6 GB (the
  keys include `runner.os`), and because a restore key seeds each new entry
  from the last, entries for inputs the manifest dropped are saved again
  forever.
- A cold cache (a new or rebuilt runner, a new dev host, an evicted hosted
  entry) depends on downloads.xiph.org, opus-codec.org, and the ITU being up
  and fast; an outage fails `just ci` on that runner.
- No one prunes `~/.cache/kodecs` on hosts or runners.

Ruled out as cache machinery: mbx caches Cargo build outputs through its
shim and has no blob API, and fedora's shared artifact cache
(`/artifacts/<prefix>/<key>`, dotfiles `fedora/README.md`) is reachable only
from tailnet dev hosts: the public slots' egress table blocks it by design,
and hosted runners have no tailnet.

Settled by the existing design: the cache stays content-addressed by the
manifest's sha256, the only key that both survives a URL change and catches
an origin that changed a file in place (the keying question below confirms
it).

If the maintainer picks "Tighten what exists":

- Agent: the three Nightly jobs restore one entry,
  `inputs-<hashFiles(inputs.txt)>`, with `enableCrossOsArchive: true`, so
  Linux and Windows share it (verify the Windows restore lands in
  `%USERPROFILE%\.cache\kodecs`, where `just fetch` and `build.rs` look).
- Agent: split restore and save, as `fuzz.yml` does, and before saving
  delete each cache entry whose sha256 is in neither `inputs.txt` nor the
  bench baseline's manifest, so a dropped input leaves the cache on the next
  save.
- Validation: dispatch Nightly twice on the branch's merged tree; the second
  run's jobs log no `fetching` line and the cache list shows one `inputs-`
  entry.

If the maintainer picks "Add a mirror", the location question below decides
where, and the quest grows to [M]: the manifest's URL column names the
mirror, with the origin URL kept beside it for provenance, and a recipe
uploads a new input to the mirror before its manifest line lands.

## Waiting

- Maintainer: How far should input caching go? Dev hosts and the merge queue already restore every input from `~/.cache/kodecs/<sha256>` (the last five queue builds, on four runners, downloaded nothing), and #18 adds Nightly `actions/cache` steps. What remains is cold misses (about 9 minutes per new runner or host for the ITU archives, and a failed `just ci` there if an origin is down) and hosted-cache hygiene (one copy per OS, dropped inputs never leave).
  - Tighten what exists (Recommended) - one cross-OS hosted entry pruned to the manifest before each save; no new service. Cold misses happen once per runner per input change, which costs less than running a mirror.
  - Add a mirror for cold misses - removes the dependency on xiph, opus-codec.org, and the ITU at cold start and makes a cold fetch fast, but adds an upload step to every new input and a store to keep.
  - Drop the quest - #18's caches plus the runners' persistent `HOME` already cover repeated fetches; accept one copy per OS and stale entries.
- Maintainer: If inputs get a mirror, where should it live? It must reach the public queue runners, hosted Nightly runners, and native Windows, and the H.264 archives are ITU-T H.264.1 conformance streams whose redistribution terms need checking before any public copy.
  - GitHub release assets on moq-dev/kodecs (Recommended) - reachable from every environment over GitHub's CDN, named by sha256, no new service; needs the ITU's terms to allow redistribution (xiph's and the RFC 8251 vectors' BSD terms do), else keep the ITU archives on their origin.
  - Nix fixed-output derivations substituted from nix.moq.dev - reuses the binary cache, but reverses the maintainer's 2026-12-01 decision in [#35](https://github.com/moq-dev/kodecs/pull/35) to move inputs out of Nix so Windows runs the same pipeline, and Windows would still download from the origin.
  - fedora's shared artifact cache (`kodecs/` prefix) - existing machinery, but only tailnet dev hosts can read it, so it misses the queue runners and Nightly, where cold misses cost the most.
- Maintainer: Should the cache stay keyed by each input's sha256? It is today (`~/.cache/kodecs/<sha256>/`, and the hosted key hashes `inputs.txt`).
  - Content hash (Recommended) - an entry survives a URL or mirror change, two manifests (head and a bench baseline) share entries, and a file changed in place at its URL fails the hash instead of being served stale.
  - URL - readable names, but a moved URL downloads again and the URL alone cannot tell that the bytes changed.
- Maintainer: Should anything prune `~/.cache/kodecs` on dev hosts and queue runners? Entries are never removed, but inputs change rarely (1.7 GB on fedora today).
  - No pruning (Recommended) - one directory per input version, and pruning to the current manifest would delete entries other branches and bench baselines still use.
  - Prune by age in `just fetch` - touch each entry it uses and delete those unused for 30 days; bounded, at the cost of a re-download for a long-idle branch.

## Required

- [H.264 harness](/quest/m1/kodecs-h264/harness.md) - #18 adds the 1.6 GB of ITU archives and the Nightly `actions/cache` steps this tightens
