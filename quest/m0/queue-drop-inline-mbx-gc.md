# [XS] Remove synchronous inline mbx gc from queue-build.yml

## Goal

`.github/workflows/queue-build.yml` no longer runs synchronous `mbx gc` inline during `Prepare the cache` on every merge-group candidate, leaving cache eviction to the runner host's scheduled maintenance so merge-queue builds never stall on garbage collection.

Non-goals: switching `queue-build.yml` from `backend: local` to `backend: remote` (owned by open PR [moq-dev/kodecs#228](https://github.com/moq-dev/kodecs/pull/228)) or unpinning `mbx` `2.0.0` (owned by open PR [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226)).

## Plan

Coordinate with open PRs [moq-dev/kodecs#228](https://github.com/moq-dev/kodecs/pull/228), [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226), and [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209) (cost audit).

Implementation guidance:

- In `.github/workflows/queue-build.yml`'s `Prepare the cache` step, delete the inline `mbx gc` command and update the comment above it (keep the `mbx-versions` stamp cleanup on version change and the `gc.auto == false` guard so background sweeps still cannot evict outputs mid-build).
- Confirm that runner hosts (`fedora`, `desktop`, `nixos`) run periodic out-of-band `mbx gc` via dotfiles' maintenance timer; if any runner host lacks an out-of-band sweep, file a follow-up in `kixel-ai/dotfiles` rather than keeping synchronous GC on the queue critical path.
- Validate with `actionlint` and `quest check`, and verify the next merge-group run finishes `Prepare the cache` in under a second.

## Related

- [Adopt quest.toml content-addressed task caching](/quest/m0/quest-toml-task-cache.md) - skips unchanged queue tasks
- [Audit build and CI cost](/quest/m2/audit-cost.md) - cost audit tracking merge-queue latency
