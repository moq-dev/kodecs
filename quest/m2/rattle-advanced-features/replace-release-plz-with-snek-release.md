# [M] Replace release-plz with snek release and retire .release-plz.toml

## Goal

Replace `release-plz` with `snek release {bump, publish}` across
`.github/workflows/release.yml`, `just/nightly.just`, `just/gate.just`,
`quest.toml`, `flake.nix`, and `just/rattle.py`, and retire `.release-plz.toml`
in two sequenced landings once Stage 1 shadow CI
([snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md))
and fail-closed freshness
([adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md))
have landed, open release PR [#843](https://github.com/moq-dev/kodecs/pull/843)
is settled, and a live `main` publish under `environment: publish` proves
registry/artifact readback, OIDC credentials, duplicate-publish/rerun/rollback
behavior, and the release-PR/changelog/GitHub-Release workflow.

Non-goals: introducing `snek release plan` shadow CI for the first time (owned
by
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md));
keeping a permanent dual-stack shim running both `release-plz` and
`snek release` after the verified publish; or closing
[#743](https://github.com/moq-dev/kodecs/issues/743) (`#743` was a Cloudflare
404 edge-cache issue on `mir.moq.dev` tracked in `quest/m0/mir-404-no-cache.md`,
unrelated to `release-plz` — do not claim `#743` is closed by this quest).

## Plan

Decided 2026-12-30 (orchestrator, `/quest-import` triage of
[#942](https://github.com/moq-dev/kodecs/issues/942)):

- ✅ Gate `release-plz` retirement and `.release-plz.toml` deletion on green
  Stage 1 shadow parity, settling open release PR `#843`, resolving the
  release-PR/changelog/GitHub-Release workflow gap, and proving a real `main`
  publish with independent registry/artifact readback before removing the
  fallback config (rejected: big-bang cutover without shadow CI; deleting
  `.release-plz.toml` before a real `main` OIDC publish is verified).

1. **Pre-cutover prerequisites and workflow design**:
   - Confirm Stage 1 shadow CI
     ([snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md))
     is green on `main` with version, `.rpkg.zst`, generated-source, checksum,
     and exclusion parity against `release-plz`, and that
     [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)
     has landed (ensuring all 13 Rattle crates package `mir/sources.sha256` and
     `manifest.sha256`).
   - Settle open release PR [#843](https://github.com/moq-dev/kodecs/pull/843)
     (`chore: release`) before cutover — either merge and publish it or close
     it cleanly — so no pending `release-plz` bump collides with `snek release`.
   - Explicitly settle the behavioral differences and preserve every safety
     guard from the current `release-plz` flow:
     - **Publish-ordering and solo-landing guards**: preserve all four guards
       from `just/nightly.just:108-152` and `.release-plz.toml:4-8`:
       1. An older push to `main` never overwrites or refreshes a newer release
          PR (`just/nightly.just:113-121` `git ls-remote origin refs/heads/main`
          check against `$GITHUB_SHA`).
       2. Skip opening/refreshing a release PR while any released crate's
          `Cargo.toml` version is ahead of its latest `<package>-v*` tag
          (`just/nightly.just:122-151`, matching `release_always = false` at
          `.release-plz.toml:8`).
       3. Only a merged release commit publishes its bumped versions (never
          auto-publish unreviewed commits).
       4. Quest's solo-landing rule (`.release-plz.toml:4-7`,
          `kixel-ai/quest/blob/main/docs/merge-queue.md`), which lands
          `release-plz-*` PRs alone so the push tip is always the exact release
          commit: either keep the `release-plz-*` branch prefix for the new
          release PRs, or update Quest's solo-landing rule first before
          renaming the branch prefix.
     - **Release-PR bot and `CHANGELOG.md`**: `snek-release` currently lacks a
       built-in GitHub release-PR bot (`kixel-ai/snek` `quest/m20/README.md`)
       and `CHANGELOG.md` generator. Implement the clean `kodecs` release-PR
       flow (either adopting upstream `snek` support if shipped by cutover, or
       running `snek release bump` onto the solo-landed release branch and
       opening/updating the PR via `moq-bot` in `release.yml` so bumps still
       land through the merge queue on protected `main`, and explicitly
       deciding whether per-crate `CHANGELOG.md` files stay generated or are
       retired).
     - **GitHub Releases**: `snek-release` currently calls
       `create_github_release` unconditionally, whereas `.release-plz.toml:10`
       sets `git_release_enable = false` (tags only). Either configure `snek`
       to honor disabled GitHub Releases (using/filing an upstream `[release]`
       toggle if needed) or intentionally adopt per-crate GitHub Releases and
       verify `moq-bot` permissions and tag/release behavior.
     - **Credentials, freshness, `#[non_exhaustive]`, and rollback**: keep
       crates.io OIDC Trusted Publishing (`environment: publish`,
       `id-token: write`, no long-lived registry tokens), preserve
       [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)'s
       release-time SHA-256 verification and `SNEK_ALLOW_MATERIALIZED=1`
       handling, confirm `kixel-ai/snek#783` (`#[non_exhaustive]` preserved by
       `mir2rs`, required in Stage 1) is active before letting `snek release`
       materialize directly (otherwise keep `just/rattle.py`'s wrapper so
       published archives never strip `#[non_exhaustive]`), and document
       rerun/rollback ownership. Note `#743` was a Cloudflare 404 edge-cache
       issue on `mir.moq.dev` (`quest/m0/mir-404-no-cache.md`), unrelated to
       `release-plz`, so never close `#743` from this quest.
2. **Landing 1 — Switch the `main` publish path while retaining `.release-plz.toml` for rollback**:
   - Because `environment: publish` deploys only from `main`
     (`.github/workflows/release.yml:125-127`), land the publish-path switch
     first while keeping `.release-plz.toml` and `pkgs.release-plz` intact so
     `just lint` / `just semver` remain unaffected and rollback is a one-commit
     revert if the first real publish fails:
     - `.github/workflows/release.yml:112-160`: switch the `release` job from
       `release-plz` to `snek release {bump, publish}` while preserving the
       `mir` and `verify-rattle-package` prerequisites,
       `concurrency: { group: release, queue: max }`, `environment: publish`,
       `id-token: write`, and `moq-bot` GitHub App token scoping.
     - `just/nightly.just:108-152`: switch `just release` to `snek release`
       backed by root `snek.toml` while preserving the publish-ordering and
       untagged-version guards (`just/nightly.just:113-151`) and release-time
       freshness / `SNEK_ALLOW_MATERIALIZED=1` verification.
   - Rewrite this quest on Landing 1 to leave Step 3 and Step 4 open (do not
     close `#942` yet).
3. **Live `main` publish verification and failure-mode drills (between Landing 1 and Landing 2)**:
   - Exercise a real `main` publish (tagged or staging release via
     `release.yml` under `environment: publish`) and verify every invariant
     before retiring `.release-plz.toml`:
     - **Independent registry/artifact readback**: verify published crate
       versions on crates.io, unpack the published `.crate` tarballs, and
       confirm materialized `src/generated/**` (including `#[non_exhaustive]`
       on exported `.rt` types), `mir/rpkg.sha256`, `mir/sources.sha256`,
       `src/generated/manifest.sha256`, and offline build/test without `snek`.
     - **OIDC Trusted Publishing**: verify token exchange under
       `environment: publish` and confirm `release = false` crates
       (`kodecs-mediacodec`, `kodecs-mediafoundation`, `kodecs-videotoolbox`,
       `kodecs-webrtc`, plus any newer excluded crate) are never attempted.
     - **Duplicate-publish idempotency**: rerun `release.yml` /
       `snek release publish` on the already-published commit/tag and confirm
       it exits cleanly without failing on already-live versions.
     - **Rerun and rollback behavior**: verify a partial mid-workspace publish
       failure can be safely rerun from the same commit without tag corruption
       or manual state repair.
     - **Release-PR / solo-landing / changelog / GitHub-Release behavior**:
       confirm the release PR lands alone via the merge queue and matches the
       settled design in Step 1.
4. **Landing 2 — Migrate remaining readers, copy first-publish docs, and delete `.release-plz.toml`**:
   - Once Step 3 passes on `main`, land the cleanup PR that closes `#942`:
     - Carry over the first-publish procedure comment from
       `.release-plz.toml:18-25` (manual first publish with a short-lived
       token, tagging `<package>-v<version>`, registering the crates.io Trusted
       Publisher for `moq-dev/kodecs` / `release.yml` / `publish`, then
       removing the `release = false` exclusion) into root `snek.toml`'s
       `[release]` section, updated for `snek release`.
     - `just/gate.just:173,532-554`: update both `.release-plz.toml` readers —
       `just lint`'s `llms.txt` published-crate check (`just/gate.just:168-181`)
       and `just semver` (`just/gate.just:532-560`) — to read root
       `snek.toml`'s `[release]` config (or delegate semver checks to
       `snek release plan` while preserving merge-base warning behavior for
       pre-existing base breaks).
     - `quest.toml:90`: replace `.release-plz.toml` in `[tests.lint]` `inputs`
       with `snek.toml`.
     - `flake.nix:303-310`: remove `pkgs.release-plz` from `devShells.release`
       and update its comment (keeping `pkgs.cargo-semver-checks` if still
       invoked by `snek release` or `just semver`).
     - `just/rattle.py`: retire the `action == "release"` wrapper
       (`just/rattle.py:632-640,649-650`, and the `release-plz` comment at
       `just/rattle.py:403`) once `snek release` directly satisfies MIR
       fetching, materialization (`kixel-ai/snek#783`), and fail-closed
       freshness (`adopt-fail-closed-mir-freshness.md`).
     - Update remaining active repo docs/quests pointing to `.release-plz.toml`
       (such as `quest/m2/platform-hw-backends/README.md:65-67` and any
       still-open crate quests) to point to root `snek.toml`'s `[release]`
       section.
     - Delete `.release-plz.toml`.
   - Run `nix develop --command just ci`,
     `nix develop --command just rattle-package`, and
     `nix develop --command just semver` (or its `snek release` replacement),
     and confirm no active workflow, recipe, or config references `release-plz`
     or `.release-plz.toml` (historical `CHANGELOG.md` entries remain intact).

## Hosts

- linux - run `just ci`, `just rattle-package`, `just semver`, and release workflow / live publish verification.

## Required

- [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md) - Stage 1 non-publishing shadow CI proving version, `.rpkg.zst`, generated-source, checksum, and exclusion parity against `release-plz`
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - ensures all 13 Rattle crates ship `mir/sources.sha256` and `manifest.sha256` and adds release-time SHA-256 verification before Stage 2 readback and wrapper retirement

## Closes

- [#942](https://github.com/moq-dev/kodecs/issues/942)

## Related

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - baseline `snek-v0.3.0` pin bump
- [#843](https://github.com/moq-dev/kodecs/pull/843) - open `release-plz` release PR to settle before cutover
- [#743](https://github.com/moq-dev/kodecs/issues/743) - unrelated `mir.moq.dev` 404 edge-cache alert (not closed by this quest)
- [kixel-ai/snek#761](https://github.com/kixel-ai/snek/issues/761) - multi-root and hyphenated crate directory support
- [kixel-ai/snek#783](https://github.com/kixel-ai/snek/issues/783) - preserve `#[non_exhaustive]` in `mir2rs`
- [kixel-ai/snek#819](https://github.com/kixel-ai/snek/issues/819) - per-crate `release = false` exclusions and semver feature-set selection
