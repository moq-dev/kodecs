# [S] Make kodecs-h265 peek_id zero-alloc and delete redundant Vui::hrd_parameters

## Goal

Fix `kodecs-h265`'s OOM-eviction correctness bug (`Sps::peek_id` at
`kodecs-h265/src/sps.rt:636` heap-allocates via `unescape()`, causing
`Parser::parse_sps` / `CaseParser::parse_sps` at `parser.rt:214, 245` to skip
eviction and keep a stale parameter set on `OutOfMemory`) and delete the
redundant inline `Vui::hrd_parameters: Hrd` field (`kodecs-h265/src/vui.rt:139,
196-197`) that duplicates `Vui::hrd: Option<Hrd>` (with `[Option<SubLayerHrd>;
7]` inline after `#1055` and deep `Hrd::try_clone()` copies of CPB `Vec`s).

Aim to land before release PR `#1037` takes `kodecs-h265` to `0.8.0` so the
breaking removal folds into one `0.x` bump instead of two — do **not** hold
`#1037` for this quest (if `#1037` merges first, land cleanly with `!` for
`0.9.0`).

Non-goals: retiring the 6 remaining by-value `Sps`/`Pps` shims or changing
`Units` error reporting (owned by
[h265-borrow-cleanup-and-strict-annex-b](/quest/m2/h265-borrow-cleanup-and-strict-annex-b.md)
after `#1053` and `#1065` land); or porting the full `Parser` shell (owned by
[kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md)).

## Plan

Decided 2027-01-02 (orchestrator, `/quest-plan` audit of `#1018` and `#1055`):

- ✅ **Delete `Vui::hrd_parameters` cleanly (`0.x` break, zero external
  callers found) alongside fixing `Sps::peek_id`/`Pps::peek_id` to zero-alloc**
  (rejected: keeping `Vui::hrd_parameters` as a permanent inline struct-bloat
  compat shim; bundling with `#1053`/`#1065`-dependent borrow cleanups that
  would miss the `0.8.0` window).

1. **Zero-alloc `Sps::peek_id` and `Pps::peek_id` (`kodecs-h265/src/{sps,pps}.rt`, `specs/Allows.antt`)**:
   - Rewrite `Sps::peek_id` (`sps.rt:636`) and `Pps::peek_id` to read from a
     bounded prefix using `BitReader::ebsp` (capping the input prefix so
     `BitReader::ebsp` never scans unbounded payloads) with zero heap
     allocation, matching `kodecs-h264/src/parser.rt:392`.
   - Certify `sps::impl-Sps::peek_id` and `pps::impl-Pps::peek_id` as `no_more`
     in `kodecs-h265/specs/Allows.antt`.
   - Add a failing-allocator regression test in `kodecs-h265/tests/out_of_memory.rs`
     proving that an OOM while parsing a replacement SPS/PPS still evicts the
     stale parameter set cleanly (and stop `Parser::refresh_pps` at
     `parser.rs:386` from calling `Arc::make_mut` before `reread_pps` succeeds).
2. **Delete `Vui::hrd_parameters` (`kodecs-h265/src/vui.rt`, `specs/Lib.antt`, `MIGRATE.md`)**:
   - Remove `pub hrd_parameters: Hrd` from `Vui`, delete `Hrd::try_clone()`
     (`hrd.rt:180-189`) if unused, and attach `specs.HrdWithin` directly to
     `it.hrd` (`(h : _) → it.hrd ≡ Some h → specs.HrdWithin h`).
   - Update internal tests and `kodecs-h265/MIGRATE.md`, measuring and
     recording before/after `size_of::<Vui>()` and `size_of::<Sps>()` in PR
     `## Validation`.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h265/mir/`
     records.
   - Run `nix develop --command just ci`, `just reference` (136/136 ITU-T
     H.265.1 MD5 + 11/11 Main 10 refusals), `just miri kodecs-h265`, and
     `just rattle-package kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just reference`, `just miri kodecs-h265`, and `just rattle-package kodecs-h265`.

## Related

- [h265-borrow-cleanup-and-strict-annex-b](/quest/m2/h265-borrow-cleanup-and-strict-annex-b.md) - follows up with `&Sps`/`&Pps` borrow retirement and `Units` error reporting after `#1053` and `#1065`
- [kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md) - ports remaining `kodecs-h265` Rust shells
