# [S] Fast-path kodecs-rtmp AMF0 replay, single-pass connect_info, and small client receives

## Goal

Close both measured `kodecs-rtmp` hot-path regressions (`#1030` ARM64 AMF0
property decoding slowdown and `#1070` `+20.5%` / `+23.3%` x86-64 small 1 KiB
and 16×1 KiB coalesced client receive slowdown from `#1060`) and clean up the
remaining `#1023`/`#1038` AMF0/handshake edges:
1. **AMF0 replay (`#1030`, `kodecs-rtmp/src/amf0.rt`, `connect.rt`)**: split a
   fast, `#[inline]` replay reader for proven-valid `Values<'a>` /
   `Properties<'a>` cursors (following `kodecs-flv/src/media.rt`'s pattern
   instead of re-calling non-inlined validating `Reader::string()` +
   `Reader::value(0)` on every step), rewrite `connect_info` / `connected_info`
   (`connect.rt:45-66`) to extract all fields in a single pass instead of 7
   linear `props.get(...)` scans, stop `Writer::value` (`amf0.rt:429-430`) from
   calling `open.try_reserve(1)` on scalars, and return a typed error instead
   of clamping `StrictArray` length `> u32::MAX` (`unwrap_or(u32::MAX)`).
2. **Small client receives (`#1070`)**: profile the generated Rattle poll loop
   and payload conversion on `rtmp_client_receive` (1 KiB single and 16×1 KiB
   coalesced batch) vs server receives, and recover the `+20.5%` / `+23.3%`
   regression while preserving memory bounds, zero retention of whole coalesced
   reads for one small frame, and fallible OOM behavior.

Non-goals: weakening AMF0 UTF-8 / checked-slice validation or cursor replay
proofs (`#1038`); reintroducing infallible `BytesMut::split` control-block
allocations; or regressing send/connect throughput.

## Plan

1. **Profile `#1030` and `#1070` before editing**:
   - Reproduce `#1030` (`rtmp_amf0::properties[1024, 65536, 1048576]` on ARM64
     Linux) and `#1070` (`rtmp_client_receive` 1/16/256 KiB + 16×1 KiB
     coalesced batch vs server receiver on x86-64 Linux; add the coalesced
     batch benchmark to `kodecs-rtmp/benches/throughput.rs`).
   - Separate generated poll/state-machine overhead from allocation/copy cost
     via `perf` / `swole inspect` / disassembly.
2. **Fast-path AMF0 replay and `connect_info` (`amf0.rt`, `connect.rt`)**:
   - Add `#[inline]` fast-skip / replay helpers on `Values<'a>` and
     `Properties<'a>` (leveraging the proven `ghost valid` grammar invariants),
     and file a grounded `kixel-ai/rattle` issue if re-running `from_utf8` on
     proven-UTF-8 slices remains the limiting factor.
   - Extract all `connect_info` / `connected_info` fields in one single pass
     over `Properties` instead of 7 `props.get(...)` rescans.
   - Skip `self.open.try_reserve(1)` for scalar values in `amf0::Writer::value`
     and reject `StrictArray` lengths `> u32::MAX` with a typed error.
3. **Recover small client receive throughput (`#1070`)**:
   - Optimize the profiled client-receive poll/buffer-handoff path so both
     single 1 KiB frames and 16×1 KiB coalesced batches match or beat the
     pre-`#1060` baseline without retaining whole coalesced reads or weakening
     OOM bounds.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-rtmp/mir/`
     records.
   - Record ≥5 alternating gated A/B trials on ARM64 (`#1030` `amf0::properties`
     + `connect_properties`) and x86-64 (`#1070` `client_receive` 1/16/256 KiB
     + 16×1 KiB batch + `send`/`connect`) in PR `## Validation`.
   - Run `nix develop --command just ci`, `just miri kodecs-rtmp`,
     `just interop`, `just semver kodecs-rtmp`, and
     `just rattle-package kodecs-rtmp`.

## Hosts

- linux - run `just rattle-prove`, ARM64 (`#1030`) and x86-64 (`#1070`) `just bench`, `just ci`, `just miri kodecs-rtmp`, and `just rattle-package kodecs-rtmp`.

## Required

- [kodecs-rtmp-session-and-io](/quest/m2/shrink-rust-shells/kodecs-rtmp-session-and-io.md) - lands `#1060`'s unified Rattle session/I/O core first

## Closes

- [#1030](https://github.com/moq-dev/kodecs/issues/1030)
- [#1070](https://github.com/moq-dev/kodecs/issues/1070)
