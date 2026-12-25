# [S] Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell

## Goal

Cut cold `just verify` by ~9x–12x (41.9 s → 4.8 s on `azure-arm`, 89.8 s → ~7.5 s on `azure-x64`, 56x less CPU) with zero mutable target cache by invoking `verus` directly against Nix's prebuilt `libvstd.rlib` and `vstd.vir`, deleting `kodecs-h264/verify/Cargo.{toml,lock}`, forwarding `*args` in `just verify`, and setting `dev_shell = "verus"` / `dev_shell = "reference-build"` in `quest.toml` so unrelated flake edits no longer invalidate Verus or `clippy-reference`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` CI speedup audit):

- ✅ Invoke `verus` directly against Nix's prebuilt `libvstd.rlib`/`vstd.vir` and delete `kodecs-h264/verify/Cargo.{toml,lock}`, superseding the shared `~/.cache/kodecs/verus` + `cargo clean` target-cache workaround previously planned in [dev-shell-verus-and-platforms](/quest/m1/dev-shell-verus-and-platforms.md) (rejected: keeping `verify/Cargo.{toml,lock}` as a fallback; keeping the shared mutable `~/.cache/kodecs/verus` target cache).

Empirical baseline (`azure-arm` 5-trial alternating A/B via `quest gate`):
- Cold `cargo verus verify` takes **41.85 s wall / 653.4 s CPU** on `azure-arm` (**89.8 s** median on `azure-x64` per `quest/m2/audit-cost.md`) because `cargo-verus` rebuilds and re-verifies all 2,368 `vstd` functions (640.9 s CPU), and any extra Verus flag (such as `--time`) invalidates `vstd` (32.4 s).
- `/nix/store/*-verus-*/libexec/verus/` already ships prebuilt `libvstd.rlib`, `vstd.vir`, and proc-macro dylibs, and `kodecs-h264/verify/Cargo.toml` has no dependencies besides `vstd`. Direct `verus --crate-type=lib --edition=2024 --cfg 'feature="decode"' kodecs-h264/verify/lib.rs` ran in **4.79 s median** (range `4.74–4.87 s`, cold and warm identical, 421 verified / 0 errors, 11.7 s CPU, zero files written to the worktree).

Implementation:

1. **Direct `verus` in `justfile`**:
   - Change `verify:` to `[positional-arguments] verify *args:` so agents can pass `--verify-module ...`, `--time`, or `focus` flags without invalidating any `vstd` cache (documenting usage in the recipe comment).
   - Run `verus --crate-type=lib --edition=2024 --cfg 'feature="decode"'` plus the `unexpected_cfgs` `--check-cfg` flags that previously lived in `kodecs-h264/verify/Cargo.toml` (`cfg(verus_only)`, `cfg(verus_keep_ghost)`, `cfg(verus_keep_ghost_body)`, `cfg(fuzzing)`, `cfg(feature, values("encode", "internals"))`) on `kodecs-h264/verify/lib.rs "$@"`.
   - When `verus` is already on `PATH` (as inside `quest test`'s `dev_shell = "verus"`), `exec verus ...` directly without nested `nix develop .#verus`; otherwise `exec nix develop .#verus --command verus ...`.
2. **Delete `kodecs-h264/verify/Cargo.toml` and `kodecs-h264/verify/Cargo.lock`**:
   - Removing the standalone Cargo manifest eliminates `vstd` pin skew on `nix/verus.nix` upgrades.
   - Update `nix/verus.nix` comments (`each proof manifest's vstd pin` and `cargo-verus` depinfo comment) to match; keep `verus` wrapped with `VERUS_USE_RUSTUP=0`, `VERUS_Z3_PATH`, and `${toolchain}/bin` on `PATH` (confirm nothing else invokes `cargo-verus`).
3. **Set `dev_shell` on `[tests.verify]` and `[tests.clippy-reference]` in `quest.toml`**:
   - On `[tests.verify]`: add `dev_shell = "verus"`, remove `inputs = ["flake.nix", "flake.lock", "nix/"]` (since `quest` hashes the `dev_shell` derivation automatically), and keep `paths = ["kodecs-h264/src/", "kodecs-h264/verify/"]` (avoiding a hand-maintained module list that could silently skip proofs on new files just to save ~5 s beside longer `kodecs-h264` tests).
   - On `[tests.clippy-reference]`: add `dev_shell = "reference-build"`, remove `flake.nix`, `flake.lock`, and `nix/` from its `inputs` (keeping `clippy.toml`), and skip nested `nix develop .#reference-build` inside `just clippy-reference` when its tools/env are already active.
4. **Validation**:
   - Run `nix develop --command just ci`, `just verify`, and `just verify --verify-module decode::mc` through `quest gate`.
   - Confirm `git status` is clean after `just verify` (zero generated artifacts), confirm an unrelated `flake.nix` dev-shell edit skips `verify` when `.#verus`'s derivation is unchanged, and confirm a deliberate proof break in a verified module fails `just verify` immediately.

## Hosts

- linux - Verus releases only for Linux

## Related

- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - if landed first, update `verify` and `clippy-reference` in `just/gate.just`
- [Fix macOS git, vaapi feature leak, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - had the superseded Verus shared-target-cache item removed in favor of this quest
