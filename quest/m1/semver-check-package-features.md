# [S] Drive release-plz and just semver from per-package semver_check_features

## Goal

Drive both `release-plz` and `just semver` from `.release-plz.toml`'s
per-package `semver_check_features` so `kodecs-webrtc`'s opt-in `session`
feature (and future public opt-in features once stabilized) are semver-gated
automatically.

Non-goals: enabling `kodecs-webrtc`'s `session` feature by default (it adds
DTLS/X.509/EC deps incompatible with `wasm32-unknown-unknown`, see
`kodecs-webrtc/Cargo.toml:27-29`); splitting `kodecs-webrtc-session` into a
separate crate; gating `kodecs-h265`'s WIP `decode` feature before
[loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md)
stabilizes `Decoder` (per PR `#870`); publishing `kodecs-webrtc` itself.

## Plan

Decided 2026-12-30 (`/quest-import` triage of `#886`):

- ✅ Configure `release-plz`'s native per-package `semver_check_features` on
  `kodecs-webrtc` in `.release-plz.toml` and drive `just semver` from
  `.release-plz.toml` via Python `tomllib` once
  [mechanical-lints-and-semver-gate](/quest/m1/mechanical-lints-and-semver-gate.md)
  lands (rejected: an inline fix now, which conflicts with open PR `#863`
  rewriting `just semver` while `kodecs-webrtc` is still unpublished;
  hardcoding `kodecs-webrtc` in `just semver`, which drifts from
  `.release-plz.toml`; splitting `kodecs-webrtc-session`, which adds
  speculative crate fragmentation; documenting `session` as semver-exempt,
  which leaves `kodecs-webrtc`'s primary public `Session`/`SessionConfig`/
  `DtlsIdentity` API unguarded).

1. **Configure per-package `semver_check_features` in `.release-plz.toml`**:
   - Pinned `release-plz 0.5.0` (`flake.nix:333`) natively supports
     `semver_check_features` on `[workspace]` and `[[package]]`, and pinned
     `cargo-semver-checks 0.51.0` (`flake.nix:334`) supports
     `--default-features`, `--only-explicit-features`, `--features <NAME>`, and
     `--baseline-root <MANIFEST_ROOT>`.
   - Under `[[package]] name = "kodecs-webrtc"` (`.release-plz.toml:28-30`),
     add `semver_check_features = [["default"], ["default", "session"]]`.
   - Update `.release-plz.toml:12` so the comment reflects that workspace
     defaults check `["default"]` while public opt-in features opt in via
     per-package `semver_check_features` (leaving internal/dev features such as
     `internals` and `fuzz`, and WIP `kodecs-h265/decode`, unchecked until
     stabilized).
   - Update the first-publish instructions in `.release-plz.toml:16-22` to
     instruct the maintainer to delete only `release = false` (deleting the
     `[[package]]` table only when no other keys such as `semver_check_features`
     remain), so `kodecs-webrtc`'s `semver_check_features` survives its first
     manual publish.
   - Keep `kodecs-h265`'s WIP `decode` feature
     (`rattle/kodecs_h265/Cargo.toml:27-30`, or `kodecs-h265/Cargo.toml` after
     PR `#894`) unchecked until `loop-filters-and-conformance.md` stabilizes
     `Decoder`.
2. **Drive `just semver` from `.release-plz.toml` via Python `tomllib`**:
   - In `just/gate.just`'s `semver` recipe (moved from
     `just/nightly.just:82-130` by
     [mechanical-lints-and-semver-gate](/quest/m1/mechanical-lints-and-semver-gate.md)),
     replace the `awk` `release = false` parser and hardcoded
     `--default-features` check with a Python `tomllib` helper that reads
     `.release-plz.toml` as the single source of truth:
     - Resolve `[workspace].semver_check_features` (defaulting to `[["default"]]`
       if omitted) and per-package `[[package]]` overrides (`release = false`,
       `semver_check = false`, `semver_check_features`).
     - Fail closed on invalid configuration (such as an empty outer list
       `semver_check_features = []`, matching `release-plz 0.5.0`, or
       non-string entries).
     - Map each feature set to `cargo semver-checks check-release` flags: when
       `"default"` is in the set, pass `--default-features` plus
       `--features <name>` for every other feature in the set; otherwise pass
       `--only-explicit-features` plus `--features <name>` for every feature in
       the set.
   - Execute `cargo semver-checks check-release` across every configured
     feature set for each selected published crate, keeping the existing
     parallel per-crate runner, breaking-commit (`!:` / `BREAKING CHANGE:`)
     warning-vs-error policy, and exit-code-100 handling. Ensure per-crate
     log/status files (`$tmp/$name.log`, `$tmp/$name.status`) cannot collide
     across feature sets—either run all feature sets for a crate inside its
     single background job (aggregating logs and preserving the worst status:
     any non-100 error fails immediately, and any `100` marks the crate broken)
     or key log/status paths by both crate name and feature-set index.
   - Update the `semver` recipe doc comment in `just/gate.just` (originally
     `just/nightly.just:82-86`), and ensure `[tests.semver]` in `quest.toml`
     tracks `.release-plz.toml` (and any extracted helper script) in `inputs`.
3. **Tests and verification**:
   - Add Python unit tests (run in `just lint`) covering `[workspace]` fallback,
     per-package `semver_check_features` overrides, `release = false` /
     `semver_check = false` filtering, flag mapping for `["default"]`,
     `["default", "session"]`, `["session"]`, and `[]`, and fail-closed
     rejection of empty `semver_check_features = []`.
   - Run a negative breaking-change verification (automated test or verified
     check recorded in PR `## Validation`) against a temporary mutated copy of
     `kodecs-webrtc` using the clean checkout as `--baseline-root` (so the
     mutated copy is the new crate under test, not the baseline), with a
     deliberate breaking change to `Session::handle_input` (e.g., removing a
     parameter or changing its signature), proving `["default"]` passes (`0`)
     while `["default", "session"]` exits `100` and fails the gate.
   - Run `nix develop .#release --command just semver`,
     `nix develop --command just lint`, and `nix develop --command just ci` on
     Linux.

## Hosts

- linux - run `nix develop .#release --command just semver`, `just lint`, and `just ci`.

## Required

- [mechanical-lints-and-semver-gate](/quest/m1/mechanical-lints-and-semver-gate.md) - moves and rewrites `just semver` into `just/gate.just` and adds `[tests.semver]` to `quest.toml`

## Closes

- [#886](https://github.com/moq-dev/kodecs/issues/886)

## Related

- [loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md) - stabilizes `kodecs-h265`'s `decode` feature before opting it into `semver_check_features`
