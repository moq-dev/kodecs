# [S] Adopt kixel-ai/quest reusable nix-cache-publish.yml workflow

## Goal

Replace `.github/workflows/nix-cache.yml`'s inline `publish` job with a call to
`kixel-ai/quest/.github/workflows/nix-cache-publish.yml` pinned to a
`kixel-ai/quest` release tag's full 40-char commit SHA, and confirm the migrated
workflow publishes `[repo] cache` dev shells on both `ubuntu-24.04` and
`ubuntu-24.04-arm` including a one-time `verify: true` fresh-store substitution
check against `https://nix.kixel.quest`.

Non-goals: changing `[repo] cache` in `quest.toml`, changing the weekly schedule
or watched `push.paths`, or removing `packages.quest` from `flake.nix`.

## Plan

Decided 2026-12-25 (`/quest-import` triage of
[#580](https://github.com/moq-dev/kodecs/issues/580), re-homed from
[kixel-ai/quest#2587](https://github.com/kixel-ai/quest/issues/2587)):

- ✅ Replace `.github/workflows/nix-cache.yml`'s inline `publish` job with the
  reusable workflow once both upstream prerequisites clear, adding a
  `workflow_dispatch` boolean `verify` input (default `false`) so the one-time
  `verify: true` check on `main` needs no follow-up PR to disable (rejected:
  migrating before `packages/cache` deploys, which returns 403; pinning an
  untagged commit; leaving `verify: true` permanently on for every weekly run).

Implementation:

1. **Switch `.github/workflows/nix-cache.yml` to `nix-cache-publish.yml` (`.github/workflows/nix-cache.yml:1-48`)**:
   - Preserve top-level `name: nix-cache` (required by
     `.github/workflows/report.yml:14`, `.github/workflows/alert.yml:12`, and
     `just lint`'s schedule-watcher check at `justfile:145-165`), `on.push`
     (`branches: [main]` and all six `paths`: `flake.nix`, `flake.lock`,
     `nix/**`, `rust-toolchain.toml`, `quest.toml`, and
     `.github/workflows/nix-cache.yml`), weekly `on.schedule`
     (`cron: "0 6 * * 1"`), `concurrency` (`group: nix-cache-${{ github.ref }}`,
     `cancel-in-progress: false`), and top-level `permissions: contents: read`.
   - Extend `on.workflow_dispatch` with a boolean `verify` input (default
     `false`) so a manual dispatch on `main` can run the fresh-store
     substitution check once without a second PR.
   - Replace the inline `publish` job (`lines 25-48`) with a `uses:` call to
     `kixel-ai/quest/.github/workflows/nix-cache-publish.yml@<40-char-sha> # vX.Y.Z`
     (pinning the full commit SHA of the `kixel-ai/quest` release tag that
     contains [kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582),
     matching `.github/workflows/alert.yml:26`), keeping
     `if: github.repository == 'moq-dev/kodecs' && github.ref == 'refs/heads/main'`,
     `permissions: { contents: read, id-token: write }`, and
     `with: verify: ${{ github.event_name == 'workflow_dispatch' && inputs.verify }}`.
     Omit `runners` and `submodules` so the reusable workflow's defaults
     (`["ubuntu-24.04", "ubuntu-24.04-arm"]` and `"false"`) apply directly.
   - Keep `quest.toml`'s `[repo] cache` (`quest.toml:11-18`) and `flake.nix`'s
     `packages.quest` (`flake.nix:176`) unchanged.
2. **Pre-merge validation**:
   - Run `nix develop --command just ci` (includes `just lint`'s
     `report.yml`/`alert.yml` sync check and `.github/report-run.test/test.sh`),
     plus `actionlint` and `zizmor --offline .github` on
     `.github/workflows/nix-cache.yml`.
   - Record in PR `## Validation` that live cache publishing cannot execute on a
     PR branch because `nix.kixel.quest` accepts OIDC tokens only from protected
     `refs/heads/main` runs of `.github/workflows/nix-cache.yml`.
3. **Post-merge verification on `main`**:
   - After landing on `main`, confirm the triggered `push` run publishes on both
     `ubuntu-24.04` and `ubuntu-24.04-arm`, then dispatch one verified run
     (`gh workflow run nix-cache.yml -f verify=true`) on `main` and confirm both
     architectures pass the fresh-store substitution check from
     `https://nix.kixel.quest`.

## Waiting

- kixel-ai/dotfiles: deploy `packages/cache` Worker with [kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582) so `nix.kixel.quest` accepts `kixel-ai/quest/.github/workflows/nix-cache-publish.yml` as `job_workflow_ref` (pushes return 403 until deployed). Clear when the Worker deployment is live.
- kixel-ai/quest: publish a release tag containing [kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582) (`12183fe09094daade7257d99a96b078cc99403f1`; latest is `v0.39.33`) so `.github/workflows/nix-cache.yml` can pin the release tag's full 40-char commit SHA. Clear when a `v*` release tag descending from `12183fe0` exists on `kixel-ai/quest`.

## Closes

- [#580](https://github.com/moq-dev/kodecs/issues/580)

## Related

- [Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - also checks `nix-cache.yml` / `quest.toml` dev-shell publishing
- [kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582) - ships the reusable `nix-cache-publish.yml` workflow and Worker `job_workflow_ref` trust rule
