# [S] Retire Verus completely after kodecs-h264's last Verus proofs move to Rattle

## Goal

Remove Verus and all shared Verus toolchain, Nix dev shell, CI gate, and Cargo
plumbing from `kodecs` once
[decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
retires the final four `verus!` blocks in `kodecs-h264/src/`, fulfilling
`VISION.md`'s commitment to retire Verus in favor of a single native-Rattle
verification stack and eliminating a second Nix dev shell and CI gate job.

Non-goals: weakening or dropping any safety or bounds proof (every invariant
previously checked by Verus must already be proven in native Rattle by
[decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
before this quest starts); touching Miri, sanitizer, fuzz, or Rattle proof
gates.

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Retire Verus completely from `kodecs` as soon as
  [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
  removes the last four `verus!` blocks (`kodecs-h264/src/syntax/{bits,sps}.rs`
  and `kodecs-h264/src/decode/{mc,picture}.rs`) rather than keeping dead Verus
  plumbing, a second Nix dev shell, and an empty `just verify` gate task
  (rejected: retaining `devShells.verus` and `just verify` after `kodecs-h264`
  leaves Verus — contradicts `VISION.md`'s anti-goal against expanding Verus
  and pays ongoing Nix cache and CI maintenance cost for zero proofs; folding
  shared repo deletion into the already-claimed `[M]`
  `decoder-entropy-and-mb.md` PR).

1. **Confirm zero remaining `verus!` proofs in `kodecs-h264/src/`**:
   - Run `rg -n 'verus!|verus_only|verus_keep_ghost|verus_verify|vstd' kodecs-h264/src/`
     and confirm every formerly Verus-checked invariant (RBSP/SPS bit reading,
     `Format`/`Picture` sizing, and `Plane` padding/MC bounds) is now proven in
     native Rattle `.rt` modules.
   - Delete any residual `#[cfg(not(verus_keep_ghost))]`,
     `doc(auto_cfg(hide(verus_keep_ghost)))`, or `#[cfg_attr(verus_keep_ghost, ...)]`
     attributes in `kodecs-h264/src/` (`lib.rs`, `syntax/mod.rs`, `decode/mod.rs`,
     etc.).
2. **Delete the Verus proof crate, Nix shell, and CI gate task**:
   - Delete `kodecs-h264/verify/` (`lib.rs`, `api.rs`) and `nix/verus.nix`.
   - Remove `devShells.verus` from `flake.nix`.
   - Remove `"devShells.verus"` from `[repo].cache` and delete `[tests.verify]`
     in `quest.toml`.
   - Remove the `verify` recipe and the Windows `exec just verify` call from
     `just/gate.just`.
   - Remove `"cfg(verus_keep_ghost)"` from `[workspace.lints.rust].unexpected_cfgs`
     in root `Cargo.toml` and remove `[package.metadata.cargo-shear]`
     `ignored-paths = ["verify/lib.rs"]` from `kodecs-h264/Cargo.toml`.
3. **Update repository documentation**:
   - Update `AGENTS.md`, `README.md`, `kodecs-h264/README.md`, and
     `quest/m1/README.md` so they no longer advertise `just verify` or Verus
     as an active proof surface (keeping historical notes in
     `kodecs-h264/CHANGELOG.md` and `VISION.md` accurate).
4. **Verification**:
   - Run `rg -i verus --glob '!Cargo.lock' --glob '!**/CHANGELOG.md' --glob '!VISION.md' --glob '!quest/**'`
     confirming no active Verus references remain.
   - Run `nix flake check --no-build` (or evaluate `flake.nix` devShells),
     `nix develop --command just ci --all`, and `just rattle-package` on Linux
     (because `flake.nix`, `quest.toml`, and `just/gate.just` trigger the full
     gate, verifying the entire workspace cleanly without Verus).

## Hosts

- linux - evaluate `flake.nix` and run `just ci --all` and `just rattle-package`.

## Required

- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md) - retires the final four `verus!` blocks inside `kodecs-h264/src/`
