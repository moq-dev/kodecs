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

[The draft](https://github.com/moq-dev/kodecs/pull/337) stages the SHA-pinned
trees in `.inputs/`, resolves both harnesses' inputs at runtime, and moves them
into the default Swole pass. Linux sandbox tests and `just reference` passed.
The pinned Swole caches Linux batches only. On macOS its default pass supplies
the deterministic clock.

After the upstream fix, measure warm `just test` against the base on the same
host with the normal mbx shim. Verify replay in the same and another checkout,
then replace a staged file for each codec and verify only affected batches
rerun. Replace files by rename to preserve shared hard links. Run
`nix develop --command just ci` on Linux with user namespaces available.

## Waiting

- kixel-ai/swole: resolve [the per-launch mbx cache miss](https://github.com/kixel-ai/swole/issues/378)
  and verify the pinned CLI replays batches across Cargo invocations with mbx.

## Closes

- [#312](https://github.com/moq-dev/kodecs/issues/312)
