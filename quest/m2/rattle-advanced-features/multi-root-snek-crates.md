# [S] Let snek discover kodecs-* crates and delete the staged mirror

## Goal

Pin the first `snek` release that contains
[kixel-ai/snek#825](https://github.com/kixel-ai/snek/pull/825), so that `snek`
works on the real `kodecs-*` directories and `just/rattle.py` no longer copies
them into a temporary `rattle/kodecs_*` tree.

Non-goals: retiring all of `just/rattle.py`, which also scopes the gates, emits
for `build.rs`, and packages and releases crates; or adopting `snek release`
(owned by
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#988](https://github.com/moq-dev/kodecs/issues/988)):

- ✅ A quest of its own after the `snek-v0.3.0` bump, split from
  [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md),
  since it deletes code without `snek release` (rejected: holding the
  `snek-v0.3.0` bump for it; leaving it inside the shadow quest).

1. Bump the `snek` and `[rattle]` pins and `nix/<release-tag>.json`, as the
   previous bump did, and apply that release's other breaking changes.
2. Replace `crates-dir = "rattle"` in root `snek.toml` with
   `crates = ["rattle/*", "kodecs-*"]`. Keep `rattle/*` first, because
   `snek#825` takes its primary root from a bare `parent/*` pattern.
   `kodecs-*` directories without a `snek.toml` are skipped. Names normalize `-`
   to `_`, and a collision fails.
3. Delete the mirror in `just/rattle.py`: `location`, `workspace`,
   `update_records`, and the copies back from the staged tree in `materialize`.
   Run `snek` in the checkout itself. Keep the check that every `.rt` file has a
   crate `snek.toml`, unless `snek` refuses such a file itself.
4. Extend `.gitattributes` and its checks if `snek prove --write` now demands
   `-text` for `kodecs-*/**`.
5. Run `just rattle-prove` for all 14 crates, since `mir/sources.sha256` now
   records paths such as `kodecs-aac/src/adts.rt`. Update what strips the old
   `rattle/<crate>/` prefix, including the verifier of
   [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)
   if it landed.
6. Verify that generated Rust matches the previous pin's except where the
   release notes say so, that an unknown root key and a stale ledger still fail,
   and that `just ci` and `just rattle-package` pass from a clean checkout.

## Hosts

- linux - refresh `mir/` records and run the gates.

## Required

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - takes the earlier breaking changes first

## Waiting

- kixel-ai/snek: a release after `snek-v0.3.0` that contains `63165055e4a2686045ae1a8c477c61e844a3b32b`; verify with `gh release list -R kixel-ai/snek` and `gh api repos/kixel-ai/snek/compare/63165055e4a2686045ae1a8c477c61e844a3b32b...<tag> --jq .status` printing `ahead` or `identical`

## Closes

- [#988](https://github.com/moq-dev/kodecs/issues/988)

## Related

- [kixel-ai/snek#825](https://github.com/kixel-ai/snek/pull/825) - multi-root discovery and hyphenated directories
