# [S] Fast-path kodecs-rtmp AMF0 replay and single-pass connect_info

## Goal

Close `#1030` (ARM64 AMF0 property decoding regression after `#987`) and clean
up the remaining `#1023`/`#1038` AMF0 edges:
- Split a fast, `#[inline]` replay reader for proven-valid `Values<'a>` /
  `Properties<'a>` cursors in `kodecs-rtmp/src/amf0.rt` (following
  `kodecs-flv/src/media.rt`'s pattern instead of re-calling non-inlined
  validating `Reader::string()` + `Reader::value(0)` on every step).
- Rewrite `connect_info` / `connected_info` (`kodecs-rtmp/src/connect.rt:45-66`)
  to extract all fields in a single pass instead of 7 linear `props.get(...)`
  scans.
- Stop `amf0::Writer::value` (`amf0.rt:429-430`) from calling
  `open.try_reserve(1)` on scalars, and return a typed error instead of
  clamping `StrictArray` length `> u32::MAX` (`unwrap_or(u32::MAX)`).

Non-goals: weakening AMF0 UTF-8 / checked-slice validation or cursor replay
proofs (`#1038`); fixing `#1070`'s small client receive regression (now a
landing requirement on
[kodecs-rtmp-session-and-io](/quest/m2/shrink-rust-shells/kodecs-rtmp-session-and-io.md)
so `#1060` never lands a known receive regression); or regressing send/connect
throughput.

## Plan

1. **Profile `#1030` before editing**:
   - Reproduce `#1030` (`rtmp_amf0::properties[1024, 65536, 1048576]` on ARM64
     Linux) and inspect generated disassembly / stack layout across x86-64 and
     ARM64.
2. **Fast-path AMF0 replay and `connect_info` (`amf0.rt`, `connect.rt`)**:
   - Add `#[inline]` fast-skip / replay helpers on `Values<'a>` and
     `Properties<'a>` (leveraging the proven `ghost valid` grammar invariants),
     and file a grounded `kixel-ai/rattle` issue if re-running `from_utf8` on
     proven-UTF-8 slices remains the limiting factor.
   - Extract all `connect_info` / `connected_info` fields in one single pass
     over `Properties` instead of 7 `props.get(...)` rescans.
   - Skip `self.open.try_reserve(1)` for scalar values in `amf0::Writer::value`
     and reject `StrictArray` lengths `> u32::MAX` with a typed error.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-rtmp/mir/`
     records.
   - Record ≥5 alternating gated A/B trials on ARM64 and x86-64
     (`amf0::properties[1024, 65536, 1048576]`, `connect_properties`, and
     `client_send`/`server_send`/`client_receive`) in PR `## Validation`.
   - Run `nix develop --command just ci`, `just miri kodecs-rtmp`,
     `just interop`, `just semver kodecs-rtmp`, and
     `just rattle-package kodecs-rtmp`.

## Hosts

- linux - run `just rattle-prove`, ARM64 (`#1030`) and x86-64 `just bench`, `just ci`, `just miri kodecs-rtmp`, and `just rattle-package kodecs-rtmp`.

## Required

- [kodecs-rtmp-session-and-io](/quest/m2/shrink-rust-shells/kodecs-rtmp-session-and-io.md) - lands `#1060`'s unified Rattle session/I/O core (with `#1070` receive parity) first

## Closes

- [#1030](https://github.com/moq-dev/kodecs/issues/1030)
