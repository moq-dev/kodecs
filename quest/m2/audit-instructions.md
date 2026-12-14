# [XL] Audit agent instructions

## Goal

Audit repository agent instructions and skill stubs against recent session evidence and current harness guidance, propose edits, and update the baseline for the next run.

## Plan

Baselines from the second run (2026-12-13, cutoff `a698f90`, PRs 29-328 since `d796e03`):

- Hosts read: azure-arm, azure-x64, desktop, fedora, kixtop, mini, nixos, windows, wsl. `quest messages --since 2026-12-01` dropped other repositories' entries (unnamed directories in parentheses): azure-arm 9 (0), azure-x64 5 (0), desktop 22 (3), fedora 21 (2), kixtop 12 (1), mini 15 (0), nixos 13 (0), windows 18 (2), wsl 10 (0). 537 `moq-dev/kodecs` entries (401 answers, 136 messages). `~/work/k264` had 0 entries on all five hosts where it still exists (`desktop`, `fedora`, `kixtop`, `mini`, `nixos`), so future runs can skip it. Local transcripts with a kodecs working directory: 1,127 Claude Code and 912 Codex (2,039 total); ClickHouse `v_sessions` recorded 2,199 sessions (1,328 Claude Code, 825 Codex, 44 Antigravity, 2 Grok).
- Sizes: `AGENTS.md` 1,813 bytes and 20 lines with this run's edits (down from 1,973 bytes / 20 lines; Claude Code's target is under 200 lines; Codex's `project_doc_max_bytes` defaults to 32 KiB). Twelve vendored quest skills in each of `.claude/skills/` and `.agents/skills/` (PR #325 bumps quest to v0.39.14, adding `quest-back` for 13), descriptions 111-185 characters each and 1,713 in total — far under Claude Code's 1,536 per skill, the Agent Skills spec's 1,024, and Codex's 8,000-character list fallback.
- Loading: Claude Code 2.1.332-2.1.346 (no `CLAUDE.md` at or above checkouts on any host; loads `AGENTS.md` natively). Codex 0.167.1-0.177.4 loaded `AGENTS.md` in 855 of 912 kodecs transcripts (100% on `wsl`, `kixtop`, `azure-arm`, `windows`, `azure-x64`; sampled misses on `fedora`/`nixos`/`desktop` were usage-limit-aborted review sessions that errored before sending user instructions). Antigravity 1.5.27 (on all eight non-Windows hosts; 44 kodecs sessions) loads `AGENTS.md` and `.agents/skills/*/SKILL.md` natively, and also discovers `GEMINI.md` and `.agent/`/`_agents/`/`_agent/`.
- Guidance read 2026-12-13: `quest guide prompting`, Claude Code memory/skills docs, OpenAI Codex `AGENTS.md`/`project_doc_max_bytes`/skills docs, Agent Skills spec (`agentskills.io`), and Antigravity's `agy-customizations` guide.
- Prior check-first items resolved: zero post-Dec-2 sessions improvised a fuzz toolchain after PR #57 landed `just fuzz` in `.#fuzz` (all fuzzing used `just fuzz`); zero kodecs sessions ran inside a `moq-dev/moq` worktree's `.tmp/` after Dec 2.

Edits in [moq-dev/kodecs#333](https://github.com/moq-dev/kodecs/pull/333) (maintainer-approved):

- Added `kixel-ai/klaw` to `AGENTS.md`'s `# Upstreams & Downstreams` (now a dev-dependency in `kodecs-rtmp`, `kodecs-srt`, and `kodecs-vaapi`).
- Consolidated `AGENTS.md`'s 581-byte `#[ignore]` hardware/V4L2/interop bullet into one shorter rule that avoids recipe-name drift and cues agents changing FFI, hardware, H.264, or interop code to run the matching hardware or Nightly recipe from `just --list` when the host has the prerequisite (otherwise noting the gap in the PR).
- Deleted `RISK.md` instead of expanding its paths ([kixel-ai/quest#1823](https://github.com/kixel-ai/quest/pull/1823) removed risk-based routing, and both pinned and incoming Quest versions ignore the file).

Kept rules and why:

- `nix develop --command just ci` before pushing: pushing sessions ran it overwhelmingly (`wsl` 97/97, `fedora` 60/63, `kixtop` 14/14, `nixos` 16/17).
- Windows `just` / Linux-only merge queue gate: prevents Windows agents from assuming a local `just ci` covers Linux-only checks (Verus, reference crate, Linux FFI).
- No MoQ crate or concept (with `kio` exception): actively caught two MoQ leaks during `kodecs-mpegts` extraction (PRs #221 and #249).
- Cross-repo `[patch.crates-io]` rule: needed whenever work spans `kodecs` and `moq-dev/moq`.
- `#[ignore = "requires ..."]` fail-on-missing-prerequisite rule: keeps hardware, `vivid`, and loopback-interop tests from silently passing without their environment.
- `# Upstreams & Downstreams`: used by `/quest-plan` and `/quest-import` per `quest guide` Creation.
- The `quest context` line: quest vendors it.

Check first:

- Whether agents changing FFI (`kodecs-pipewire`, `kodecs-alsa`, `kodecs-v4l`, `kodecs-vaapi`, `kodecs-nvenc`), H.264, or interop code run `just miri`, `just sanitize`, `just reference`, and `just interop` locally when the host supports them (or note the gap in the PR), and whether new Nightly `Sanitizers`/`Miri` regressions stop recurring.
- Whether PR #325 (`quest` v0.39.14) landed cleanly and all 13 vendored skill descriptions remain within budget.

No `Required` on m1: m1 also holds kodecs-h264's decoder, which would hold this audit for months.

## Role

- advice

## Scheduled

- 2026-12-20 - one week after the last run
