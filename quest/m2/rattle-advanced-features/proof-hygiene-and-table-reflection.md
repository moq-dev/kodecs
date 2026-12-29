# [S] Scope PREFIX-default_tactic, reflect static tables with eq_of_all_below, and adopt stdlib proof rulesets

## Goal

Speed up Rattle proving, delete duplicated proof boilerplate, and remove
defensive runtime table clamps and `.expect` panics across `kodecs-h264`,
`kodecs-srt`, `kodecs-opus`, `kodecs-aac`, `rattle/kodecs_h265`, `rattle/rbsp`,
`kodecs-rtmp`, and `kodecs-flv` by adopting module-scoped
`PREFIX-default_tactic`, `native.Bool.{of_all_below,eq_of_all_below}`,
`by_decoding`, `f-loop-i-bound`, and built-in stdlib rulesets (`with_powers`,
`joining`, `growing`, `removing`, `zeroing`, `Listing`).

Non-goals: rewriting proof-only test separation (`ForTests.antt`, tracked
upstream in [kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662));
mounting `antt/lib/solver` (tracked in
[kixel-ai/rattle#89](https://github.com/kixel-ai/rattle/issues/89)); or
altering wire formats or public Rust APIs.

## Plan

All prover hooks and rulesets below are verified available on pinned
`snek-v0.2.0` + Rattle `3237c1496b`:

1. **Split monolithic global `default_tactic` into `PREFIX-default_tactic`**:
   - **`kodecs-h264/proofs/Lib.antt:29-35`**: currently dumps **67 lemmas**
     (`Frames`, `Orders`, `Weights`, `lanes`, `with_powers`) globally onto
     every single goal in the crate — which will severely slow proving as
     [syntax-and-transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
     (PR #766 adds 14 new proof files) and remaining decoder/encoder quests
     land. Keep a lean crate `default_tactic = auto` and scope module rulesets
     via `dpb-default_tactic`, `engine-default_tactic`, `luma-default_tactic`,
     `chroma-default_tactic`, `blend-default_tactic`, `rows-default_tactic`,
     and `scalar-default_tactic` (longest-prefix match in Rattle's prover).
   - **`kodecs-srt/proofs/Lib.antt:26-32`**: similarly split its **62 global
     lemmas** (`Lost`, `Queue`, `Ring`, `Store`, `Window`) into module-scoped
     `lost-default_tactic`, `queue-default_tactic`, `ring-default_tactic`,
     `receive-default_tactic`, and `send-default_tactic` so pure modules
     (`clock`, `control`, `handshake`, `options`, `pace`, `rate`) stay fast.
2. **Reflect static lookup tables with `native.Bool.{of_all_below,eq_of_all_below}`**:
   - **`kodecs-h264`**: replace the hand-rolled recursive checkers
     `all 128`/`one` (`proofs/States.antt:39-52`) and `quarters 64`/`go`
     (`proofs/Decision.antt:22-37`) with `of_all_below` / `eq_of_all_below`
     (and delete duplicate helpers `Decision.antt:17-20` vs `Scalar.antt:19-23`
     and `Same.antt:11-15` vs `native.List.drop_of_length-le`).
   - **`kodecs-opus`**: prove static table value invariants via
     `eq_of_all_below` / `of_all_below` and delete the defensive runtime
     clamps/unwraps they guard (skip `CACHE_INDEX` because its first eight
     entries at `celt/tables.rt:56` are `-1` and `PulseCache::new` accepts any
     `band < 21`, `depth <= 4`):
     - `BITREV{480,240,120,60} < n4` (`celt/fft.rt:49`, `celt/mdct.rt:63,133`)
     - `TBANDS <= 240` (`opus/analysis.rt:251`)
     - `NLSF_CB1_WGHT >= 1` (`silk/nlsf.rt:144`)
     - ICDF tables terminating in `0` (`decoder.rt:141-155` / `silk.rt:134-143`)
   - **`kodecs-aac`**: prove `QMF < 5` (`hybrid.rt:62-63`),
     `PARAM < bands` (`hybrid.rt:211,220,226`), `TREE < 826` (`sbr.rt:104`),
     `SYMBOLS < 1241` (`huffman.rt:53`), `DELTAS` (`bands.rt:118`), and
     `CODES` (`quantize.rt:375`) to delete redundant runtime clamps.
   - *(Note: leave `rattle/kodecs_h265/src/scaling.rt:130`'s zero-coefficient
     check intact — it guards peer-supplied coded scaling lists from
     `read_list` whose `wrapping_add_signed` can wrap to `0`, not just static
     `INTRA`/`INTER` defaults.)*
3. **Deduplicate proof helpers, adopt stdlib rulesets, and prove `by_decoding` round-trips**:
   - Replace verbatim duplicated `power_upto*` / `power_next` / `first_bits`
     helpers across `rattle/rbsp/proofs/Lib.antt:18-39`,
     `rattle/kodecs_h265/proofs/Lib.antt:19-30`, and
     `kodecs-aac/proofs/Lib.antt:17-39` with `Rattle.core.specs.Lemmas.Auto.with_powers`
     (and share `first_bits` or let `rbsp` export the lemma where crates depend
     on it).
   - Collapse manual list/element boilerplate in
     `kodecs-srt/proofs/{Ring,Queue,Window}.antt`,
     `kodecs-rtmp/proofs/Lib.antt:16-36`, and `rattle/kodecs_h265/proofs/Lib.antt:44-81`
     using `Rattle.alloc.specs.Lemmas.Rules.{joining,growing,removing,zeroing}`
     and replace trivial loop invariants (`i <= len`) with `f-loop-i-bound`
     where applicable.
   - Prove `by_decoding` round-trip validity on `kodecs-rtmp/src/amf0.rt`
     (to also eliminate the three `.expect("validated AMF0 ...")` calls in
     `kodecs-rtmp/src/amf0/deserialization.rs:88,99,110`, carry the validated
     cursor across `mir2rs` as an opaque Rattle iterator type so `next` no
     longer re-parses arbitrary raw `bytes`/`count` via `Values::resume` /
     `Properties::resume`; if an opaque cursor regresses AMF0 benchmarks, keep
     the `.rt` round-trip proof only and document the shell boundary). Prove
     slice-bound postconditions on `kodecs-flv/src/{file,media,script}.rt`
     (removing `.expect` in `kodecs-flv/src/shell.rs:251` where proven) and
     `kodecs-rtsp` (`Driver::receive` `used <= data.len()`, `Parameter`
     `start <= end <= len`).
4. **Verification**:
   - Measure before/after `snek prove` wall times on `kodecs-h264` and
     `kodecs-srt` on Linux, commit refreshed `mir/` records, and run
     `nix develop --command just ci` and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, proof-time measurements, `just ci`, and `just rattle-package`.

## Related

- [syntax-and-transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - coordinate `kodecs-h264/proofs/Lib.antt` prefix split cleanly with PR #766
- [kixel-ai/rattle#90](https://github.com/kixel-ai/rattle/issues/90) - upstream `antt report` / `info` profiling
- [kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662) - upstream `ForTests.antt` and `snek check --report`
