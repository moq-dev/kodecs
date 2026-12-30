# [S] Isolate Miri sysroot by Nix toolchain identity

## Goal

Key `just miri`'s Miri sysroot via `MIRI_SYSROOT` (preserving `XDG_CACHE_HOME`)
by resolved Nix toolchain identity (`rustc -vV`, `cargo miri --version`, and
`rustc --print sysroot`) with per-`(key, target)` locking and fail-closed
readiness validation so concurrent jobs on different Nix nightlies never
contaminate `$HOME/.cache/miri/non-rustup` (`rustc E0514`) or hide `snek` and
`kodecs` caches.

Non-goals: overriding `XDG_CACHE_HOME`, exporting a `$HOME`-expanded
`MIRI_SYSROOT` from `flake.nix`'s `shellHook`, or rebuilding a fresh Miri
sysroot per invocation in `mktemp -d`.

## Plan

Decided 2026-12-30 (triage, `/quest-import` of
[#915](https://github.com/moq-dev/kodecs/issues/915)):

- ✅ Key `MIRI_SYSROOT` at runtime in `just/gate.just:miri-crates` by hashing
  `rustc -vV`, `cargo miri --version`, and `rustc --print sysroot`, serialize
  `cargo miri setup --print-sysroot` per `(key, target)` under `flock`, and
  verify the printed sysroot matches `$MIRI_SYSROOT` with the target's
  `.rustc-build-sysroot-hash` present before running `cargo miri test`
  subprocesses.
  - Rejected: overriding `XDG_CACHE_HOME` — breaks `snek fetch`
    (`${XDG_CACHE_HOME:-$HOME/.cache}/snek/mir/`, `just/rattle.py:525-528`) and
    hides `$XDG_CACHE_HOME/kodecs/` test fixtures
    (`kodecs-h264-harness/src/inputs.rs:64-73`,
    `kodecs-opus-harness/build.rs:131-143`).
  - Rejected: exporting `$HOME`-expanded `MIRI_SYSROOT` from `flake.nix`
    `shellHook` — poisons Quest's shared task cache keys across hosts/users.
  - Rejected: creating a fresh `mktemp -d` sysroot per invocation — rebuilds
    `std` on every single Miri task (expensive on `main` and 19x worse once
    PR `#889` lands).
  - Rejected: holding the `flock` across `cargo miri test` — serializes all
    parallel Miri gate tasks and still cannot prevent another repo on another
    Nix nightly from overwriting `$HOME/.cache/miri/non-rustup`.

### Verified root cause

- `flake.nix:222-243` pins `devShells.nightly` without `rustup`, so
  `cargo-miri` defaults to the unkeyed shared directory
  `${XDG_CACHE_HOME:-$HOME/.cache}/miri/non-rustup`.
- `just/gate.just:706-709` only serializes `cargo miri setup` within `kodecs`
  via `$cache/miri-setup.lock`; concurrent jobs running another repo's Nix
  nightly (e.g. `moq-dev/moq` on nightly `75a3786af` vs `kodecs`'s
  `bdf712ee8`) overwrite `non-rustup` mid-test, triggering `rustc E0514` on
  `std` and `test`.
- Open PR `#889` expands Miri from 5 FFI tasks to 19 tasks across host plus
  `x86_64-unknown-linux-gnu` and `armv7-unknown-linux-gnueabihf`
  (`just/gate.just` `miri-crates`), multiplying the blast radius of any shared
  sysroot collision.

### Implementation steps

1. **Compute toolchain-keyed `MIRI_SYSROOT` at runtime in
   `just/gate.just:miri-crates`** (`just/gate.just:689-755`; coordinate with
   open PR `#889` if it touches `miri-crates` first):
   - Hash `rustc -vV`, `cargo miri --version`, and `rustc --print sysroot`
     (e.g. via `sha256sum | cut -c1-16`) into `$key` — do not modify
     `XDG_CACHE_HOME` and do not set `MIRI_SYSROOT` in `flake.nix`.
   - Set `export MIRI_SYSROOT="${XDG_CACHE_HOME:-$HOME/.cache}/kodecs/miri/$key"`
     so setup and every `cargo miri test` subprocess inherit the exact same
     toolchain-isolated sysroot while `snek` and `kodecs` caches remain at
     their normal `XDG_CACHE_HOME` locations.
2. **Per-`(key, target)` locked setup with fail-closed readiness check**:
   - Write a small helper function in `miri-crates` for setting up the host
     target and any cross `--target "$target"` (supporting PR `#889`'s
     `x86_64-unknown-linux-gnu` and `armv7-unknown-linux-gnueabihf` targets):
     - Acquire `flock --close` on a lockfile beside `$MIRI_SYSROOT` keyed by
       `($key, $target)` (avoiding lock contention between distinct toolchains
       or targets while serializing concurrent setup of the same pair).
     - Note (empirically verified on `.#nightly`): `cargo miri setup
       --print-sysroot` actually runs setup into `$MIRI_SYSROOT` and writes
       `$MIRI_SYSROOT/lib/rustlib/$target/.rustc-build-sysroot-hash`, so run it
       **inside** the lock in a single invocation rather than calling it
       unlocked outside the lock.
     - Inside the lock: if `$MIRI_SYSROOT/lib/rustlib/$target` exists without
       `.rustc-build-sysroot-hash` (an interrupted prior build), remove only
       `$MIRI_SYSROOT/lib/rustlib/$target` (never wipe all of `$MIRI_SYSROOT`
       under a per-target lock, which would delete another target's `std` while
       its tests run); then run `sysroot=$(cargo miri setup --print-sysroot
       [--target "$target"])`.
     - Fail closed inside/after setup: assert `[[ "$sysroot" == "$MIRI_SYSROOT"
       ]]` and that `$MIRI_SYSROOT/lib/rustlib/$target/.rustc-build-sysroot-hash`
       exists before launching `cargo miri test` subprocesses.
3. **Verification**:
   - Run `nix develop --command just miri` (and `nix develop --command just ci`)
     on Linux and confirm `snek fetch` (`$XDG_CACHE_HOME/snek/mir/`) and
     `$XDG_CACHE_HOME/kodecs/` test fixtures remain reachable without re-fetch.
   - Test concurrent overlapping Miri runs under a shared temporary
     `HOME`/`XDG_CACHE_HOME` using two different Nix nightly toolchains (or a
     simulated second toolchain populating `miri/non-rustup`), verifying zero
     `E0514` errors and independent `$MIRI_SYSROOT` paths.
   - Test recovery from an interrupted partial per-target sysroot directory
     (missing `.rustc-build-sysroot-hash`) without disturbing a sibling
     target's sysroot under the same `$MIRI_SYSROOT`.

## Hosts

- linux - Nix devShells.nightly shared-host Miri execution

## Closes

- [#915](https://github.com/moq-dev/kodecs/issues/915)

## Related

- [miri-mir2rs-and-32bit-tests](/quest/m1/miri-mir2rs-and-32bit-tests.md) - expands Miri to 19 tasks across host, `x86_64`, and `armv7`
- [#889](https://github.com/moq-dev/kodecs/pull/889) - open PR implementing `miri-mir2rs-and-32bit-tests`
