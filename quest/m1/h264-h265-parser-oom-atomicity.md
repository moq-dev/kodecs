# [S] Fix kodecs-h265 stale Parser::pps() and kodecs-h264 encoder commit order

## Goal

Close the remaining parser and encoder state-consistency bugs in `kodecs-h264`
and `kodecs-h265`: commit
`rate::Control` after `next_dpb.store()` in `kodecs-h264::Encoder`, expose
`SpsBuilder::gaps_in_frame_num_allowed` instead of mutating a built `Sps`,
ensure `kodecs-h265::Parser::pps(id)` never returns a stale or orphaned
`Arc<Pps>` after SPS replacement or malformed-SPS eviction, and fix the
duplicate `### Added` heading in `kodecs-h265/CHANGELOG.md:35`.

Non-goals: staging `kodecs-h264`'s `parse_sps` PPS re-parses, since the SPS is
evicted on OOM, every slice naming those PPSs then fails with `Error::Missing`,
and the next SPS re-reads them all; changing `kodecs-h264`'s documented fail-closed SPS eviction contract
on OOM (`kodecs-h264/tests/out_of_memory.rs:243-268`, `kodecs-h264/README.md:235-241`)
or making Rust stdlib `Arc::new` fallible; changing `kodecs-h264` or `kodecs-h265`
public semver (keep `SliceHeaderBuilder` ref methods from `#938` as already
published in `0.10.0`); H.264 encoder speed optimization or H.265 decoder
buffer pooling (tracked in `m2`).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Fix all `h264`/`h265` parser/encoder consistency & stale-PPS bugs in one
  `m1` quest** while preserving `kodecs-h264`'s deliberate fail-closed SPS
  eviction contract, and fix `kodecs-h265/CHANGELOG.md:35` here (rejected:
  retaining the old SPS on replacement OOM, which would silently decode later
  slices against stale parameters and invert `#990`'s `out_of_memory.rs` tests;
  fixing `CHANGELOG.md` in a separate PR that triggers full `kodecs-h265` CI).

1. **`kodecs-h264` encoder commit order & `SpsBuilder::gaps_in_frame_num_allowed`**:
   - In `Encoder`'s frame encode (`kodecs-h264/src/encode/mod.rs:630-668`), run
     `next_dpb.store(...)?` before `control.commit(...)` (and truncate `out` on error) so a DPB store
     error cannot leave rate control advanced or partial bytes appended.
   - Add `SpsBuilder::gaps_in_frame_num_allowed(mut self, enabled: bool)` (or
     crate-internal builder parameter passed through `api::build_sps`) and stop
     mutating `sps.gaps_in_frame_num_allowed` after `SpsBuilder::build()?` at
     `kodecs-h264/src/encode/mod.rs:378`.
2. **`kodecs-h265` stale & orphaned `Parser::pps(id)` & `CHANGELOG.md`**:
   - In `kodecs-h265/src/parser.rs:155-160, 253-257, 266-290, 405-413`, ensure
     `Parser::pps(id)` never exposes a PPS parsed against a replaced **or
     evicted** SPS:
     - Handle both normal SPS replacement (`stored.stale = true` at lines
       283-290) **and** the malformed replacement SPS eviction path at lines
       253-257 (which clears `state.sps[id] = None` and returns early before
       marking matching PPSs stale).
     - Either invalidate/refresh matching PPSs on both paths or check both
       `!stored.stale` and that `state.sps[stored.sps_id as usize]` is present
       (consistent with `Parser::parse_slice`), adding regression tests for:
       (a) valid replacement SPS, (b) incompatible replacement SPS, and
       (c) malformed replacement SPS whose ID can be peeked.
   - Merge the malformed duplicate `### Added` section at
     `kodecs-h265/CHANGELOG.md:35` into `## [0.7.0]`'s `### Added` section.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records if
     any `.rt` changed.
   - Run `nix develop --command just ci`, `just reference`,
     `just semver kodecs-h264 kodecs-h265`, and
     `just rattle-package kodecs-h264 kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, `just reference`, `just ci`, `just semver`, and `just rattle-package`.

## Related

- [h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md) - `m2` H.264 encoder hot-path & benchmark follow-up
- [kixel-ai/rattle#172](https://github.com/kixel-ai/rattle/issues/172) - upstream `Vec::Hash` allowance needed to later retire `kodecs-h264/src/record.rt` and `kodecs-h265/src/record.rt`
