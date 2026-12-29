# [S] Promote diff-scoped just reference into the Linux merge queue

## Goal

Run `just reference` (OpenH264, FFmpeg, x264, and libvmaf differential checks
plus differential fuzz corpus replay for H.264 and H.265) as a diff-scoped task
in Linux `just ci` (`quest.toml`) whenever `kodecs-h264`, `rattle/kodecs_h265`,
`rattle/rbsp`, `kodecs-h264-harness`, or `kodecs-h264-reference` changes, so
differential codec regressions block merge immediately instead of waiting up to
24 hours for Nightly.

Non-goals: running `just reference` on unrelated container/protocol/audio PRs
(diff-scoping keeps unrelated PRs fast); running `just reference` on Windows or
macOS (Linux Nix `.#reference` shell only); removing the Nightly `reference`
job (Nightly keeps running it on `main` as a full backstop).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Promote diff-scoped `just reference` into Linux `just ci` on our
  self-hosted merge queue (`quest.toml`) for H.264/H.265/RBSP changes instead
  of only running `clippy-reference` in the queue (rejected: leaving
  differential FFmpeg/OpenH264/x264/VMAF testing exclusively in Nightly).

1. **Add `[tests.reference]` to `quest.toml`**:
   - Note that `flake.nix` already caches `devShells.reference` in
     `quest.toml:19` (`cache = [..., "devShells.reference", ...]`), so the
     self-hosted queue runner (`queue-build.yml`) gets OpenH264, FFmpeg, x264,
     and libvmaf directly from the Nix binary cache with no cold C build.
   - Replace or pair `[tests.clippy-reference]` (`quest.toml:90-108`) with
     `[tests.reference]` (`tier = "gate"`, `os = ["linux"]`,
     `dev_shell = "reference"`, `cpu_features = true`), scoped to the exact
     same `paths` (`kodecs-h264-reference/`, `kodecs-h264/`,
     `kodecs-h264-harness/`, `rattle/rbsp/`, `rattle/kodecs_h265/`) and
     `inputs` (`clippy.toml`, `inputs/h264-conformance.txt`,
     `inputs/h264-clips.txt`, `inputs/h264-sources.txt`).
   - Either move the `reference` recipe from `just/nightly.just:28` into
     `just/gate.just` (already in `quest.toml`'s `invalidate_all`) or add
     `just/nightly.just` to `[tests.reference].inputs` / `invalidate_all`, so a
     PR that breaks the recipe cannot bypass the gate.
   - Avoid spawning nested `nix develop .#reference` inside `[tests.reference]`
     when already inside `dev_shell = "reference"` (check `KODECS_OPENH264` and
     `pkg-config --exists libavcodec x264 libvmaf` in the `reference` recipe,
     matching `just/gate.just:320-328`'s `clippy-reference` pattern).
   - Confirm fixture fetching/caching works cleanly on the queue runner (self-hosted
     runners persist `~/.cache/kodecs` locally; `just reference` already depends
     on `fetch`, and avoid re-downloading raw y4m sources when cached). Measure
     the wall-clock time of `just reference` on Linux and confirm it fits well
     within `queue-build.yml:59`'s 60-minute ceiling.
2. **Update docs**:
   - Update `Cargo.toml:30-31`, `README.md:166`, and `just/nightly.just:21-26`
     comments that previously said the merge queue only lints
     `kodecs-h264-reference`.
3. **Verification**:
   - Run `nix develop --command just reference` and
     `nix develop --command just ci --all` on Linux, recording the measured
     wall-clock duration of `[tests.reference]` in PR `## Validation`.

## Hosts

- linux - run `just reference` and full `just ci --all` (editing `quest.toml` triggers the full gate).
