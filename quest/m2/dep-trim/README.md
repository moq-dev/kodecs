# Trim bloated, duplicate, and replaceable dependencies

## Goal

Cut compile time, lockfile duplication (eradicating `rustix`, `windows-sys v0.61`, 4 duplicate RustCrypto major-version families, and all 3 non-`rind` `syn v2` paths so `syn v2` leaves `Cargo.lock` once `/quest/m2/kodecs-rtmp-drop-fp9-handshake.md` also lands), proc-macro drag, and Nix dev-shell bloat across `kodecs`'s Rust and Nix dependencies—preserving public APIs, wire formats, MSRV 1.91, and runtime behavior.

Non-goals: breaking public API changes (`kodecs-nvenc`'s `cudarc` stays because `moq-dev/moq`'s `moq-video` shares `CudaContext` with its PTX kernels and Vulkan interop; `kodecs-vaapi`'s `anyhow` removal stays separate breaking work), replacing SRT's RustCrypto primitives, or duplicating tracked quests (`#467` in `/quest/m1/dev-shell-verus-and-platforms.md`, `rind` in `/quest/m2/kodecs-rtmp-drop-fp9-handshake.md`, `#539` in `/quest/m2/kodecs-h265-rattle.md`, `#563` in `/quest/m2/klaw-0-7.md`, `/quest/m1/verus-direct-invocation.md`, and stale `nightly.yml` action pins in `/quest/m0/nightly-ci-reliability-and-budget.md`).

## Plan

Every child targets one self-contained group of dependency cuts, swaps, or feature trims identified in the 2026-12-25 dependency audit and lands independently in parallel with no cross-child blockers.

Shared verification rules for every child:

- Regenerate affected lockfiles (`Cargo.lock` or `flake.lock`) and report the observed before/after crate, duplicate-version, proc-macro, or Nix lockfile/closure count in PR `## Validation`.
- Preserve public APIs (`just semver`), wire formats, MSRV 1.91 compatibility, and runtime behavior.
- Run `nix develop --command just ci` before pushing.
