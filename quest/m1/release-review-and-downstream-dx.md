# [S] Add REVIEW.md, narrow AGENTS.md & scope H.264 impl rules, and add just check-downstream

## Goal

Stop false-positive version-bump review rounds ([moq-dev/kodecs#508](https://github.com/moq-dev/kodecs/pull/508), [moq-dev/kodecs#509](https://github.com/moq-dev/kodecs/pull/509), [moq-dev/kodecs#526](https://github.com/moq-dev/kodecs/pull/526)), stale hand-edited `[Unreleased]` changelogs ([moq-dev/kodecs#488](https://github.com/moq-dev/kodecs/pull/488), [moq-dev/kodecs#514](https://github.com/moq-dev/kodecs/pull/514)), root-level H.264 implementation-rule leakage ([moq-dev/kodecs#524](https://github.com/moq-dev/kodecs/pull/524)), and ad-hoc 200-turn `moq-dev/moq` throwaway clones by adding `REVIEW.md`, keeping the clean-room rule in root `AGENTS.md` while moving H.264 implementation rules to `kodecs-h264/AGENTS.md`, narrowing root `AGENTS.md`'s cross-repo `moq` rule, and adding `just check-downstream`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Approve all three rule updates: add `REVIEW.md` for `release-plz` version/changelog ownership, narrow root `AGENTS.md`'s cross-repo `moq` rule to use `just check-downstream` instead of hand-porting all of `moq-*` into multi-comment PR patches, and move H.264-specific rules into `kodecs-h264/AGENTS.md` (rejected: keeping all H.264 rules in root `AGENTS.md`; prose-only boundary without `just check-downstream`).

Implementation (keep always-loaded files tiny per `quest guide prompting`):

1. **Create `REVIEW.md`**:
   - State concisely that `release-plz` owns all `Cargo.toml` version bumps and `CHANGELOG.md` generation from conventional commit titles (`!` / `BREAKING CHANGE:`). Reviewers must not ask feature PRs to manually bump `Cargo.toml` versions or hand-edit `[Unreleased]` `CHANGELOG.md` sections; breaking PRs need only a `!` commit/PR title and `MIGRATE.md` notes when migration is non-obvious.
   - Mention the `just lint` / hardware-recipe expectations (`just miri`, `just reference`, `just interop`, `just nvidia`/`vaapi`/`v4l2`) when reviewing FFI, codec, or protocol changes.
2. **Update `AGENTS.md` and create `kodecs-h264/AGENTS.md`**:
   - **Keep the H.264 clean-room rule in root `AGENTS.md`** (never read x264, FFmpeg, or other copyleft codec source while working on `kodecs-h264`, even when starting at the repo root or inspecting `kodecs-h264-reference` / `kodecs-h264-harness`).
   - Move only the three `kodecs-h264` implementation rules (`unsafe` SIMD wrapper contracts, Verus surface restriction, and progressive 8-bit 4:2:0 decoder scope) into `kodecs-h264/AGENTS.md`, leaving a brief pointer beside the clean-room rule (`see kodecs-h264/AGENTS.md before editing kodecs-h264`) as a fallback for harnesses that only auto-load instructions from the root down to their start directory (alongside `quest context`'s existing rule to read every `AGENTS.md` on an edited file's path).
   - Add one line in root `AGENTS.md` noting that `release-plz` owns `Cargo.toml` versions and `CHANGELOG.md` entries (never hand-bump versions or hand-edit `[Unreleased]` in feature PRs).
   - Narrow the cross-repo `moq-dev/moq` rule in root `AGENTS.md`: verify downstream compatibility via `just check-downstream` when non-breaking or checking an API shape, and do not hand-port whole `moq-*` crates into multi-comment `git apply` patches inside `kodecs` PRs unless explicitly asked (let `moq-dev/moq`'s adoption PR own the port once published).
3. **Add `just check-downstream` recipe**:
   - Create `just check-downstream <moq-crate> [cargo-args...]` that creates an ephemeral detached worktree from `~/work/moq` under `.tmp/moq` (never `/tmp`, keeping `TMPDIR=$PWD/.tmp` off small tmpfs and sharing `mbx`), passes `--config 'patch.crates-io.<crate>.path="..."'` for this checkout's crates without editing `moq`'s `Cargo.toml`, runs `cargo check`/`test` on the named `moq` crate, and cleans up `.tmp/moq` via `trap` on exit.
4. **Validation**:
   - Verify `kodecs-h264/AGENTS.md` is concise and loaded/referenced cleanly, test `just check-downstream` on a real `moq` crate (such as `moq-srt` or `moq-rtmp`), and run `nix develop --command just ci`.
