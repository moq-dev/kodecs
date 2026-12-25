# [M] Migrate kodecs-pipewire, kodecs-rtmp, kodecs-srt, and kodecs-vaapi to klaw 0.7

## Goal

Upgrade all four `klaw`-tested crates (`kodecs-pipewire`, `kodecs-rtmp`, `kodecs-srt`, and `kodecs-vaapi`) from `klaw 0.6.0` to `klaw 0.7.0`, migrating all ten history models and three state machines to the 0.7 API with `.max_depth(d)` wherever every history terminates and zero weakened invariants or coverage regressions.

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` master backlog reconciliation):

- ✅ Track [moq-dev/kodecs#563](https://github.com/moq-dev/kodecs/issues/563) in `m2` gated on `klaw 0.7.0` publishing to crates.io ([kixel-ai/klaw#85](https://github.com/kixel-ai/klaw/pull/85)) so `/quest-run` picks it up automatically once released (rejected: leaving `#563` unquested or migrating against an unpublished git rev).

Implementation:

1. **Bump manifests & lockfile**:
   - Update `klaw` from `0.6.0` to `0.7` in `kodecs-pipewire/Cargo.toml`, `kodecs-rtmp/Cargo.toml`, `kodecs-srt/Cargo.toml`, and `kodecs-vaapi/Cargo.toml`, and refresh `Cargo.lock`.
2. **Migrate the 10 history models and 3 machines** (following `kixel-ai/klaw`'s `skills/klaw/SKILL.md` and `#563`):
   - Move `Explore` methods into `impl Machine` and delete `type Output`.
   - Migrate `step(&self, event, cx: &mut Step<'_, Self>)`: reject disabled events with `Err(Disabled)` before calling `cx.mutate()` or `cx.replace(next)`, convert `out.push(x)` to `cx.emit(|| x)` and output checks to `cx.require`, and route any direct test `step` calls through an inherent method (or `0.7`'s fixed-schedule API per [kixel-ai/klaw#81](https://github.com/kixel-ai/klaw/issues/81)).
   - Update fairness (`Fairness::{Unfair, Weak, Strong}`, dropping `Fair::strong`), drop `.exact()` (keeping `.fingerprint()` only where memory footprint requires it), and choose `.max_depth(d)` over `.up_to(d)` for every history that always terminates.
   - Update `replay(&mut ReplayCx)`, `klaw::{Error, Violation, Exceeded}`, `Report` (`.stats`, `.witness(name)`), `.cover_quiet` / `.find_quiet`, `.parallel()` / `.threads(n)` placement before `.cover()`, `Violation::trace()`, and `TaskId::index()`.
3. **Verification**:
   - Run `nix develop --command just ci` on Linux (verifying all four crates' `klaw` suites compile and pass with no dropped properties or reduced search depth).

## Hosts

- linux - `kodecs-pipewire` and `kodecs-vaapi` compile and test on Linux

## Waiting

- kixel-ai/klaw: publish `klaw 0.7.0` to crates.io ([kixel-ai/klaw#85](https://github.com/kixel-ai/klaw/pull/85)). Clear when `klaw 0.7.0` is available on crates.io.

## Closes

- [#563](https://github.com/moq-dev/kodecs/issues/563)
