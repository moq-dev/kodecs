# [XS] Isolate doctests from concurrent Cargo rebuilds in the Linux gate

## Goal

Eliminate the shared `CARGO_TARGET_DIR` race in the Linux gate (`#1052`) where
concurrent `test` / `clippy` rebuilds overwrite a dependency `.rlib` while
`rustdoc` in the `doctest` task is moving between packages (`extern location
for kodecs_h264 does not exist`), causing spurious full-workspace doctest
failures on warm target directories.

Non-goals: disabling or reducing doctest coverage; adding retries to hide the
race; or serializing all gate tasks.

## Plan

1. **Identify the exact invalidation/fingerprint mismatch causing the concurrent rebuild**:
   - Reproduce on a warm target directory under `nix develop --command just ci`
     and determine why `test-sandboxed` and `doctest` produce different Cargo
     fingerprints for the same `.rlib` in the shared `target/` directory (e.g.,
     env vars, `RUSTFLAGS`, features, or `mbx` wrapper flags).
2. **Isolate cleanly without retries (`just/gate.just` / `quest.toml`)**:
   - Either unify the Cargo invocation flags so `test` and `doctest` never
     invalidate each other's `.rlib`, or give `doctest` a dedicated target
     subdir (e.g. `${CARGO_TARGET_DIR:-target}/doctest` while keeping `mbx`
     artifact caching active so compilation stays fast).
3. **Verification**:
   - Verify a warm full-workspace `nix develop --command just ci` passes
     concurrent `test`, `clippy`, and `doctest` cleanly across all packages,
     and record wall-time / rebuild impact in PR `## Validation`.

## Hosts

- linux - reproduce and verify concurrent `just ci` with a warm target directory.

## Closes

- [#1052](https://github.com/moq-dev/kodecs/issues/1052)

## Related

- [fix-nightly-reliability-and-fail-closed-cancel](/quest/m0/fix-nightly-reliability-and-fail-closed-cancel.md) - Nightly `Full Linux gate` reliability
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into per-domain modules
