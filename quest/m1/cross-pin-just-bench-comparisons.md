# [XS] Support cross-Snek-pin baselines in local just bench comparisons

## Goal

Make local `just bench <base>` comparisons work cleanly when `<base>` pins an
older `snek` version with a different `snek.toml` schema (such as `0.2.0`
`crates_dir` vs `0.3.0` `crates-dir` vs `0.4.0` `crates = [...]`, `#1031`),
preserving the fast same-pin path and failing loudly with a clear diagnostic
when an explicitly requested baseline cannot be built.

Non-goals: changing Nightly's intentional baseline-drop behavior across pin
changes; or mutating historical checkouts' manifests or proof records.

## Plan

1. **Select each checkout's verified pinned `snek` when `[upstream.snek]` differs (`just/nightly.just`, `just/rattle.py`)**:
   - Compare the baseline worktree's `snek.toml` `[upstream.snek]` pin against
     the current tree's pin before building the baseline.
   - Keep the current same-pin path unchanged (zero overhead when pins match).
   - When pins differ, resolve or fetch the baseline's verified `snek` binary
     (from its `nix/<tag>.json` digest / Nix store) and pass it strictly to
     that baseline's build environment so one Swole runner and Rust toolchain
     measure both trees cleanly without editing either checkout.
   - Fail loudly up front with an actionable error if a requested historical
     pin cannot be resolved.
2. **Verification**:
   - Run a local cross-pin comparison (e.g. against pre-`snek-v0.3.0` commit
     `30610b0a` for a fast bench like `kodecs-mpegts --bench read`) and a
     same-pin comparison against `origin/main`, plus a negative test for an
     unresolvable pin.
   - Run `nix develop --command just lint` and `just ci`.

## Hosts

- linux - verify cross-pin and same-pin `just bench` invocations.

## Closes

- [#1031](https://github.com/moq-dev/kodecs/issues/1031)
