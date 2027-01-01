# [S] Add kodecs-h264/src/lib.rt library entry

## Goal

Give `kodecs-h264` a clean, non-duplicated `kodecs-h264/src/lib.rt` library
entry that proves under `snek`'s `Role::Library` without breaking
`kodecs-h264`'s specs, proofs, MIR records, or public Rust API, unblocking
[kixel-ai/snek#890](https://github.com/kixel-ai/snek/pull/890)
([kixel-ai/snek#785](https://github.com/kixel-ai/snek/issues/785)) to retire
the in-tree H.264 shadow ports.

Non-goals: splitting `kodecs-h264` into separate syntax and codec crates
(rejected per `VISION.md`); changing `kodecs-h264`'s public Rust API;
migrating `kodecs-h264` to multi-root `snek.toml` layout (owned by
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md));
or duplicating the ~400-line root body between `lib.rt` and `main.rt`.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-import` triage of
[#998](https://github.com/moq-dev/kodecs/issues/998)):

- ✅ **Extract root items from `kodecs-h264/src/main.rt` into submodule(s) so
  `lib.rt` and `main.rt` are thin module manifests** (matching
  `kodecs-h265/src/lib.rt` + `kodecs-h265/src/main.rt` and
  `rattle/rbsp/src/lib.rt`): move the ~400 lines of root motion/transform types
  and functions (`kodecs-h264/src/main.rt:67-462`) into submodule(s) (e.g.
  `motion.rt` and `transform.rt`), keeping `lib.rt` and `main.rt` thin. Real
  submodules are preferred long-term even if `include!` in Rattle avoids
  `.antt`/`snek.toml` path churn; duplicating the ~460-line body between
  `lib.rt` and `main.rt` is forbidden (rejected: `[XS]` inline fix without
  dedicated quest tracking and `Role::Library` verification).
- ✅ **Expose the full library module closure needed by `kodecs-h264`'s
  `specs/*.antt` and `proofs/*.antt`** (rejected: syntax-only `lib.rt`
  exposing only `sps`, because `snek` (`snek/src/plan.rs:1043-1180,2337-2366`)
  compiles all `specs/*.antt` and non-`ForTests` `proofs/*.antt` in
  `Role::Library`—including `specs/Lib.antt:7` and 29 proof files; rejected:
  splitting `kodecs-h264` into separate syntax and codec crates per
  `VISION.md`).

1. **Extract root motion/transform items out of `kodecs-h264/src/main.rt`**:
   - Move the root motion/transform types and functions in
     `kodecs-h264/src/main.rt:67-462` into dedicated submodule(s) (e.g.
     `motion.rt` and `transform.rt`).
   - Update internal `crate::*` imports in
     `kodecs-h264/src/encode_chroma.rt:67,71`,
     `kodecs-h264/src/decode_inter.rt:561-563,674-685`, and
     `kodecs-h264/src/transform_cases.rt:38-105` (plus any other crate-root
     references).
   - Update `kodecs-h264/specs/Lib.antt:7`,
     `kodecs-h264/specs/Allows.antt:10-77`, affected `kodecs-h264/proofs/*.antt`
     goal names (`TransformStrips.antt`, `TransformMacroblock.antt`, etc.), and
     `kodecs-h264/snek.toml` (`avx2-roots` and `exports`).
2. **Add `kodecs-h264/src/lib.rt` as a thin module manifest**:
   - Mirror the module declarations of `kodecs-h264/src/main.rt` (without
     `fn main()`), matching `kodecs-h265/src/lib.rt:1-23`.
   - Declare both `#![total]` and `#![never_panics]` in **both**
     `kodecs-h264/src/lib.rt` and `kodecs-h264/src/main.rt`
     (`just/invariants.py:271-278`).
   - Handle `kodecs-h264/proofs/Invariants.antt:274-278`
     (`syntax_cases-stream`, `write_cases-units`): either keep those case
     modules declared in `lib.rt` (matching `kodecs-h265/src/lib.rt:6`
     declaring `pub mod cases;`) or move their invariants to `ForTests` if
     excluding `*_cases` from `lib.rt`.
3. **Prove `Role::Library` mechanically (critical CI blind spot) and run full
   checks**:
   - **Critical CI blind spot:** `just rattle-prove` and `just ci` run
     `Role::Program` (`src/main.rt`) whenever `src/main.rt` exists
     (`snek/src/plan.rs:1025-1037`), so they do **not** compile or prove
     `src/lib.rt` because no crate in `kodecs` depends on `kodecs_h264`.
   - The implementation PR **must** prove `Role::Library` mechanically—e.g. via
     a throwaway dependent Rattle crate under `.tmp/` importing
     `kodecs_h264::sps::SpsMetadata`, or by proving
     [kixel-ai/snek#890](https://github.com/kixel-ai/snek/pull/890)'s
     `rattle/mux_size` against the branch—and record that verification in PR
     `## Validation`.
   - Run `just rattle-prove` on Linux (x86-64 or ARM64) or ARM64 macOS and
     commit refreshed `kodecs-h264/mir/` records.
   - Run `nix develop --command just ci`, `just semver kodecs-h264`, and
     `just rattle-package kodecs-h264` (offline crates.io build without `snek`
     on `PATH`).

## Hosts

- linux - run `just rattle-prove`, `Role::Library` verification, `just ci`, `just semver kodecs-h264`, and `just rattle-package kodecs-h264` (x86-64/ARM64 Linux).

## Closes

- [#998](https://github.com/moq-dev/kodecs/issues/998)

## Related

- [kixel-ai/snek#785](https://github.com/kixel-ai/snek/issues/785) - upstream shadow-port retirement tracker
- [kixel-ai/snek#890](https://github.com/kixel-ai/snek/pull/890) - upstream draft PR held on `kodecs-h264/src/lib.rt`
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - future `snek` multi-root layout
