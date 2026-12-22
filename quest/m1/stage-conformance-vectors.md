# [S] Stage conformance vectors inside the workspace so H.264/Opus tests run sandboxed

## Goal

`kodecs-h264-harness` and `kodecs-opus-harness` run in `just test`'s sandboxed,
cached `swole test` invocation on Linux and macOS instead of its unsandboxed
`--no-sandbox --real-time` host batch, cutting warm `just test` time when
neither codec nor harness changed (their uncached host run accounted for 20.3 s
of a 34 s warm run in [moq-dev/kodecs#281](https://github.com/moq-dev/kodecs/pull/281)).

Non-goals: staging benchmark clips (`clip-*`) or raw video sources (`source-*`),
which only `just reference`, `just bench`, and `just compression` read; changing
the shared `${XDG_CACHE_HOME:-~/.cache}/kodecs/<sha256>` download cache or
Nightly's `.github/inputs-cache.sh` cache layout; or changing the Windows
Nightly's `cargo test` invocation.

## Plan

Imported from [#312](https://github.com/moq-dev/kodecs/issues/312), following
the maintainer's decision on
[kixel-ai/swole#359](https://github.com/kixel-ai/swole/issues/359) (2026-12-13)
to stage conformance vectors inside the workspace rather than add an external
read-only fixture root to `swole test` while it bridges to `vango test`.

- **Stage test inputs inside the workspace**:
  - Pick an ignored workspace directory (for example `.inputs/`, added to
    `.gitignore` and `quest.toml`'s exclusions if needed so task-cache hashing
    stays fast) and stage `opus-testvectors` and every `h264-*` entry there from
    `${XDG_CACHE_HOME:-~/.cache}/kodecs/<sha256>` at the end of `just fetch-tests`.
  - Stage files with hard links or copy-on-write clones (`cp --reflink=auto`)
    where the cache and workspace share a filesystem, falling back to plain
    copies otherwise, so `swole test`'s Linux sandbox (Landlock + read-only
    mounts) can read them and its cache hashes the staged file contents rather
    than trusting an external directory name. Keep staging idempotent and prune
    stale staged entries when `inputs.txt` changes.
- **Resolve paths at runtime in both harnesses**:
  - `kodecs-opus-harness`: stop baking an absolute `OPUS_TESTVECTORS` cache path
    into the binary in `kodecs-opus-harness/build.rs`. Resolve `opus-testvectors`
    at runtime in `kodecs-opus-harness/src/vectors.rs` relative to the workspace
    root (`CARGO_MANIFEST_DIR` at runtime -> `../.inputs/...`, matching the
    runtime `CARGO_MANIFEST_DIR` pattern from
    [moq-dev/kodecs#281](https://github.com/moq-dev/kodecs/pull/281)), falling
    back to the shared cache only if a standalone example runs without staging
    (or staging via `just fetch`). Check whether `build.rs`'s `OUT_DIR`-baked
    `LIBOPUS_1_6_1`, `LIBOPUS_1_6_1_SIMD`, and `OPUS_COMPARE` paths still allow
    same-checkout and cross-checkout `swole test` cache replay, and resolve
    them relative to `current_exe()` or workspace if needed for cross-checkout
    hits.
  - `kodecs-h264-harness`: resolve `h264-*` inputs in
    `kodecs-h264-harness/src/inputs.rs` from the staged workspace directory
    (using runtime `CARGO_MANIFEST_DIR`) while keeping `clip-*`, `source-*`, and
    unstaged `just reference` (`fetch`) reads working against the shared cache
    (or staging `h264-*` in `just fetch` as well) for `just reference`,
    `just bench`, and `just compression`. Keep Windows paths working under
    `cargo test`.
- **Move both harnesses into the sandboxed `swole test` pass**:
  - Remove `kodecs-h264-harness` and `kodecs-opus-harness` from `host=(...)` in
    `justfile`'s `test` recipe.
  - Check whether any individual conformance test needs a longer timeout than
    `swole test`'s 60 s default on slower runners (PR #281 noted ~12 s on
    desktop and ~3× slower on nixos runners); adjust `--timeout` only if a real
    run approaches 60 s.
- **Validate and measure**:
  - Measure warm `just test` before and after on the same host (including the
    `blake3` validation cost `swole test` pays over the staged archives on a
    cache hit, and an uncached `--no-cache` run) and verify both harnesses hit
    `swole test`'s cache on a repeat run and invalidate when a staged vector
    file changes.
  - Verify `just reference` (on Linux) and `nix develop --command just ci` pass.

## Closes

- [#312](https://github.com/moq-dev/kodecs/issues/312)

## Related

- [Move to the next swole release](/quest/m1/swole-release.md) - 0.2.0 cannot replay the sandboxed pass across runs, so the saving shows only after it
