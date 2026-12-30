# [S] Share one proven CABAC engine between kodecs-h264 and kodecs-h265

## Goal

Deduplicate the ~960 lines of identical proven CABAC arithmetic decoding
engine, state table, specs, and AnTT proofs across `kodecs-h264` and
`kodecs-h265` into a single `no_more`-certified Rattle library (`rattle/cabac/`).

Non-goals: sharing H.264 and H.265 context initialization tables or syntax
binarizations (each codec retains its own); placing CABAC inside `rattle/rbsp/`
or publishing a `kodecs-cabac` Cargo crate on crates.io; changing H.264 or
H.265 decoding behavior or public Rust APIs.

## Plan

Decided 2026-12-30 (`/quest-import` triage of `#877`):

- ✅ Extract the shared proven CABAC engine, `STATES` table, CABAC specs, and
  5 AnTT proof files into a dedicated Rattle-only library `rattle/cabac/` with
  no `Cargo.toml`, unified on `kodecs-h265`'s `terminate(&mut self) -> bool` +
  `bypasses(&mut self, count: u32) -> u32` API (rejected: placing CABAC inside
  `rattle/rbsp/`, which bloats non-CABAC framing consumers and
  `kodecs-rbsp-harness` with 528 lines of CABAC proofs; publishing a
  `kodecs-cabac` Cargo crate, which adds unnecessary crates.io versioning
  coupling; keeping both copies, which leaves ~950–963 identical lines to
  maintain and re-prove twice).

1. **Create the Rattle-only library `rattle/cabac/`**:
   - Place the shared library under `rattle/cabac/` with **no `Cargo.toml`**
     (`just/rattle.py:42-56,161-190,265-275,468-470`), and give
     `rattle/cabac/snek.toml` **no `[rs]` table** (unlike
     `rattle/rbsp/snek.toml:1-14`, which has `[rs]` only because
     `kodecs-rbsp-harness` calls `rbsp::start_code::find` directly). Omitting
     `[rs]` makes `rattle/cabac/` a proof-only library verified locally by
     `just/rattle.py:468-470` with no separate published MIR or standalone
     exports, while consumer programs (`kodecs-h264`'s `engine_cases` and
     `kodecs-h265`'s `decode_cases`) continue to exercise interpreter/Rust
     parity.
   - Add `rattle/cabac/src/lib.rt` (`#![total]`, `#![never_panics]`, and **no
     `#![targets(..)]`** so 32-bit `usize` proofs hold; exporting
     `pub mod engine;` and `pub mod states;`), `rattle/cabac/src/engine.rt`,
     and `rattle/cabac/src/states.rt` (keeping `pub const STATES: [u64; 128]`
     public for `kodecs-h264/src/encode_cabac.rt:3,21`).
   - Unify `engine.rt` on `rattle/kodecs_h265/src/decode/engine.rt:1-264`'s
     cleaner `terminate(&mut self) -> bool` (`:211-227`) and
     `bypasses(&mut self, count: u32) -> u32` (`:231-240`), retiring
     `kodecs-h264/src/engine.rt:62-68`'s `Terminated<'a>` enum.
   - Add `rattle/cabac/specs/Allows.antt` certifying `("", no_more)`,
     `rattle/cabac/specs/Lib.antt` (moving the CABAC specs from
     `rattle/kodecs_h265/specs/Cabac.antt:1-141` /
     `kodecs-h264/specs/Lib.antt:212-344`), and
     `rattle/cabac/proofs/{Lib,Invariants,Lists,Registers,States,Decision,Steps,Bins}.antt`
     (moving the 528 lines of CABAC proofs plus `Lists.antt`'s `gets` helper
     from `rattle/kodecs_h265/proofs/Decode/Lists.antt`—which `Bins.antt`
     imports—the `peek_end`/`bypasses`/`exp_golomb` loop invariants from
     `kodecs-h264/proofs/Invariants.antt:126-135` and
     `rattle/kodecs_h265/proofs/Invariants.antt:208-220`, and
     `engine-default_tactic = (with_powers)`).
2. **Wire `kodecs-h264` and `kodecs-h265` to `cabac` and delete both duplicates**:
   - Add `"cabac"` to `deps` in `kodecs-h264/snek.toml:1` and
     `rattle/kodecs_h265/snek.toml:1` (or `kodecs-h265/snek.toml` if PR `#894`
     lands first).
   - Add the `cabac` directory to `cargo::rerun-if-changed` in
     `kodecs-h264/build.rs:42-52` (`"../rattle/cabac"`) and
     `rattle/kodecs_h265/build.rs:47-56` (`"../cabac"`, or `"../rattle/cabac"`
     after PR `#894`).
   - In `kodecs-h265` (currently `rattle/kodecs_h265/`, or `kodecs-h265/` after
     PR `#894`): update `rattle/kodecs_h265/src/decode/cabac.rt:4` (and any
     sibling decode modules referencing `engine`) to import
     `cabac::engine::{Context, Engine}`; delete
     `rattle/kodecs_h265/src/decode/engine.rt`,
     `rattle/kodecs_h265/src/decode/states.rt`,
     `rattle/kodecs_h265/specs/Cabac.antt`,
     `rattle/kodecs_h265/proofs/Decode.antt`, and
     `rattle/kodecs_h265/proofs/Decode/{Lists,Registers,States,Decision,Steps,Bins}.antt`
     (`Lists.antt` is used only by `Bins.antt`); remove `pub mod engine;` /
     `mod states;` from `rattle/kodecs_h265/src/decode.rt:6,13`, `Cabac` from
     `rattle/kodecs_h265/specs/Lib.antt:3-4`, `pub mod Decode` from
     `rattle/kodecs_h265/proofs/Lib.antt:36`, `decode-engine-*` from
     `rattle/kodecs_h265/proofs/Invariants.antt:208-220`, and
     `("decode::engine", no_more)` from
     `rattle/kodecs_h265/specs/Allows.antt:41`.
   - In `kodecs-h264`:
     - Update `kodecs-h264/src/encode_cabac.rt:3,21` to import
       `cabac::states::STATES`, and update
       `kodecs-h264/proofs/EncodeCabac.antt:6-11` (`STATES`,
       `Decision.{byte, fitting}`, `States.row`, `Registers.{few, full}`) to
       import from `Rattle.cabac.*` (or, if Rattle restricts cross-crate
       proof-module imports, move/expose the needed proven
       transition/normalization lemmas or helpers in `cabac` without duplicating
       the table or proofs).
     - Update `kodecs-h264/src/engine_cases.rt:3,43-58` to use
       `cabac::engine::{Context, Engine}` and
       `if engine.terminate() { let consumed = engine.consumed(); ... }`.
     - Simplify `kodecs-h264`'s CABAC decoder caller for
       `terminate(&mut self) -> bool`: if `kodecs-h264/src/decode/cabac.rs:6,10-17,63,98-174`
       is still in Rust (before PR `#837`), drop `Terminated<'a>` in favor of
       `Registers<'a>` and keep only the minimal exports/forwarding needed by
       `kodecs-h264/snek.toml:71-81`; if PR `#837` has already ported it to
       `kodecs-h264/src/decode_cabac.rt`, import `cabac::engine::{Context, Engine}`
       directly in `decode_cabac.rt` and drop `Terminated` / direct `engine`
       exports from `kodecs-h264/snek.toml`.
     - Delete `kodecs-h264/src/engine.rt`, `kodecs-h264/src/states.rt`, and
       `kodecs-h264/proofs/{Registers,States,Decision,Steps,Bins}.antt`; remove
       `pub mod engine;` / `mod states;` from `kodecs-h264/src/main.rt:14,23`
       (keeping thin forwarding only if pre-PR `#837` Rust exports need it),
       CABAC specs from `kodecs-h264/specs/Lib.antt:8,212-344`, `engine-*` from
       `kodecs-h264/proofs/Invariants.antt:126-135`, the 5 CABAC modules
       (`Bins`, `Decision`, `Registers`, `States`, `Steps`) and
       `engine-default_tactic` from `kodecs-h264/proofs/Lib.antt:15-22,50`, and
       `("engine", no_more)` from `kodecs-h264/specs/Allows.antt:10`.
3. **Update `quest.toml` path triggers and refresh MIR**:
   - Add `"rattle/cabac/"` alongside `"rattle/rbsp/"` in `quest.toml`:
     `[tests.reference].paths` (`:98-104`), `[tests.miri-vaapi].inputs`
     (`:177-186`), and `[tests.miri-nvenc].inputs` (`:202-211`), and check
     `unit_inputs` on `[tests.{clippy,test,doctest}]` so edits to
     `rattle/cabac/` cleanly invalidate `kodecs-h264` and `kodecs-h265`
     (`[tests.rattle]`, `[tests.rattle-package]`, and `[tests.lint]` already
     cover `rattle/**`).
   - Run `just rattle-prove` on Linux and commit the refreshed `mir/` records.
4. **Verification**:
   - Run `nix develop --command just rattle-check`,
     `nix develop --command just ci`, `nix develop --command just reference`,
     and `nix develop --command just rattle-package` on Linux, confirming exact
     no-semantic-diff pass on both `kodecs-h264` (99/99 ITU-T H.264.1
     conformance + encoder CABAC tests) and `kodecs-h265` (Main slice CABAC +
     `decode_cases` parity) and offline crates.io archive builds without `snek`.
   - Run `just bench main -- -p kodecs-h264-reference` (whose decode benchmark
     includes Main CABAC streams) and record before/after throughput in PR
     `## Validation` to confirm the cross-crate boundary (and any pre-PR `#837`
     Rust forwarding layer) does not regress CABAC decode speed.

## Hosts

- linux - run `just rattle-prove`, `just rattle-check`, `just ci`, `just reference`, and `just rattle-package`.

## Closes

- [#877](https://github.com/moq-dev/kodecs/issues/877)

## Related

- [decoder-entropy-and-mb](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md) - open PR `#837` ports `kodecs-h264/src/decode/cabac.rs` to `decode_cabac.rt`
- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - open PR `#894` moves `rattle/kodecs_h265` to `kodecs-h265/`
- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md) - downstream consumer of the shared CABAC engine
