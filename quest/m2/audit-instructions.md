# [XL] Audit agent instructions

## Goal

Audit repository agent instructions and skill stubs against recent session evidence and current harness guidance, propose edits, and update the baseline for the next run.

## Plan

Baselines from the third run (2026-12-20, cutoff `174b45e`, 43 commits / PRs 329-411 since `a698f90`; also checked #408, #409, and open #412/#415):

- Hosts read: azure-arm, azure-x64, desktop, fedora, mini, nixos, windows (`kixtop` offline; `wsl` retired after 2026-12-16). `quest messages` was removed in [kixel-ai/quest#2025](https://github.com/kixel-ai/quest/pull/2025), so evidence came from ClickHouse `quest query` (`v_sessions`, `v_session_pulls`, `v_breakages`, `review_findings` + `v_finding_outcomes`, `v_pulls`, `v_review_runs`, `v_pr_review_coverage`), GitHub Actions Nightly/Fuzz/Queue runs, and `every-host` local transcripts. ClickHouse `v_sessions` (`named_at >= '2026-12-13'`) recorded 1,214 sessions (634 Claude Code, 537 Codex, 43 Antigravity). Local kodecs transcripts since 2026-12-13 on reachable hosts: 85 Claude Code, 147 Codex, 30 Antigravity.
- Sizes: `AGENTS.md` 1,813 bytes and 20 lines (unchanged; Claude Code's target is under 200 lines; Codex's `project_doc_max_bytes` defaults to 32 KiB). Thirteen vendored quest skills in each of `.claude/skills/` and `.agents/skills/` (PR #325 added `quest-back`); after syncing `quest-advice/SKILL.md` with `quest init` (175 -> 199 characters), descriptions are 103-246 characters each and 2,018 in total — far under Claude Code's 1,536 per skill, the Agent Skills spec's 1,024, and Codex's 8,000-character list fallback.
- Loading: Claude Code 2.1.341-2.1.353 (no `CLAUDE.md`, `GEMINI.md`, or `AGENTS.md` at or above checkouts on any reachable host; loads `AGENTS.md` natively). Codex 0.177.4-0.179.0 loaded `AGENTS.md` in 147 of 147 (100%) kodecs transcripts across reachable hosts (`desktop` 53/53, `azure-x64` 40/40, `azure-arm` 31/31, `fedora` 15/15, `mini` 7/7, `nixos` 1/1; `windows` 0). Antigravity 1.5.27 loads `AGENTS.md` and `.agents/skills/*/SKILL.md` natively.
- Guidance read 2026-12-20: `quest guide prompting`, Claude Code memory/skills docs, OpenAI Codex `AGENTS.md`/`project_doc_max_bytes`/skills docs, Agent Skills spec (`agentskills.io`), and Antigravity's `agy-customizations` guide — no budget or discovery-path changes affecting kodecs since 2026-12-13.
- Prior check-first items:
  - PR #325 (`quest` v0.39.13) landed cleanly with 13 skills in budget, but PR #351 bumped `flake.lock`'s `quest` input to `f6b942ed` (removing `quest advise --quest <path>` from [kixel-ai/quest#2137](https://github.com/kixel-ai/quest/pull/2137)) and PR #345 later bumped it to `30239851` (adding auto-invocation wording from [kixel-ai/quest#2151](https://github.com/kixel-ai/quest/pull/2151)) without re-running `quest init`, leaving `.claude/skills/quest-advice/SKILL.md` and `.agents/skills/quest-advice/SKILL.md` stale. Fixed in this run via `quest init`.
  - Non-gate Nightly/hardware recipes: zero new Nightly regressions were introduced after PR #333 merged on 2026-12-14 (all 8 `v_breakages` fixes since Dec 14 had pre-Dec-14 culprits, and Nightly run `50628842081` on 2026-12-20 passed all 7 test jobs: Windows, Sanitizers, V4L2, Miri, Semver, RTMP/SRT interop, and Reference decoders; only Rust benchmarks timed out at 1h, tracked by open PR #177). Adoption rose sharply (`just vaapi` on AMD/Intel in PRs #378, #406, #412; PipeWire ASan/LSan in PR #381; `just semver` in PR #382; `just reference` in PR #387; `just interop` in PRs #386, #388, #406, #409; non-Linux gaps noted in PRs #360, #380), and the `fail rather than returning early` clause caught AV1 tests silently passing when AV1 was unavailable in PR #373 review. Remaining gaps: PRs #355/#384 (`kodecs-srt`) and #364/#408 (`kodecs-h264`) stopped at `just ci`, and no FFI PR (#378, #381, #406, #412) recorded running `just miri`.

Edits in [moq-dev/kodecs#414](https://github.com/moq-dev/kodecs/pull/414):

- Synced `.claude/skills/quest-advice/SKILL.md` and `.agents/skills/quest-advice/SKILL.md` via `quest init` to match `flake.lock`'s pinned Quest (`30239851`, identical to host Quest `f4572ce`).
- Left `AGENTS.md` unchanged (every rule and upstream/downstream entry verified live; zero local sessions hit `quest: command not found` after PR #345 moved Quest out of `devShells.default`, with all 7 transcript matches being PR #345/#415 review discussions).

Kept rules and why:

- `nix develop --command just ci` before pushing: matches `.github/workflows/queue-build.yml`, followed across pushing sessions, and all 30 recent `Queue` runs passed on first try.
- Windows `just` / Linux-only merge queue gate: prevents Windows agents from assuming a local `just ci` covers Linux-only checks (Verus, reference crate, Linux FFI).
- No MoQ crate or concept (with `kio` exception): keeps the workspace boundary crisp (caught two MoQ leaks in PRs #221 and #249).
- Cross-repo `[patch.crates-io]` rule: needed whenever work spans `kodecs` and `moq-dev/moq` (8 direct crate dependencies verified in PR #404).
- `#[ignore = "requires ..."]` fail-on-missing-prerequisite and matching hardware/Nightly recipe rule: actively caught silent-skip AV1 hardware tests in PR #373 review and coincided with zero new Nightly regressions since PR #333 merged.
- `# Upstreams & Downstreams`: matches `Cargo.toml`, `kodecs-*/Cargo.toml`, `flake.nix`, and `.github/workflows/` (`rind`, `klaw`, `swole`, `quest`; downstreams `moq-dev/moq` and `kixel-ai/kixel.ai`); used by `/quest-plan` and `/quest-import` per `quest guide` Creation.
- The `quest context` line: matches `quest init` byte-for-byte.

Check first:

- Whether FFI PRs (`kodecs-pipewire`, `kodecs-alsa`, `kodecs-vaapi`, `kodecs-nvenc`) run `just miri`, whether `kodecs-v4l` PRs run `just v4l2` or `just sanitize`, and whether `kodecs-srt`/`kodecs-h264` PRs run `just interop`/`just reference` (or note the gap in `## Validation`), and whether any omission causes a Nightly regression.
- Whether future `flake.lock` Quest bumps keep `.claude/skills/` and `.agents/skills/` in sync via `quest init` (avoiding drift like PRs #351 and #345 left on `quest-advice/SKILL.md`), and whether all 13 vendored skill descriptions remain within budget.
- Whether any workflow or non-host-Quest runner hits `quest: command not found` after PR #345 removed `quest` from `devShells.default` (caught in PR #415 review on 2026-12-20).

No `Required` on m1: m1 also holds kodecs-h264's decoder, which would hold this audit for months.

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Scheduled

- 2027-01-20 - one month after the last run
