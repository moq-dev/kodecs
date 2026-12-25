# [L] Port kodecs-mpegts demux, mux, clocks, and T-STD scheduler to native Rattle

## Goal

Port `kodecs-mpegts`'s pure-integer sans-IO transport-stream engine (188-byte
packet/PSI/SI/PES/descriptor framing, 33-bit PCR/PTS/DTS modular clock and
release-clock recovery, multi-clock health/damage monitoring, mux-rate/T-STD
scheduling, and demux/video-timing state) to proven `#![total]` /
`#![never_panics]` native Rattle inside `kodecs-mpegts` behind a thin Rust API
shell, reviving the direction of closed
[#544](https://github.com/moq-dev/kodecs/issues/544) now that `consolidate.md`
was dropped and the Rattle-first policy is settled, while keeping offline
crates.io `.rs` builds intact.

Non-goals: replacing `std::time::Instant` in `demux::Arrival`'s public Rust
API; pulling MoQ broadcast/ingest concepts into `kodecs-mpegts`.

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Port `kodecs-mpegts` directly to native Rattle in `moq-dev/kodecs` once
  [kodecs-h265-rattle.md](/quest/m2/kodecs-h265-rattle.md) wires `snek` (no
  shadow port in `kixel-ai/rattle2`).

Implementation:

1. **Port pure integer framing, clocks, scheduling, and demux state**:
   - Port `kodecs-mpegts/src/{packet,psi,si,descriptor,pes,clock,release_clock,health,damage,mux_rate,schedule,step,video}.rs`
     and `kodecs-mpegts/src/demux/{mod,programs,unclaimed}.rs` into proven
     `#![total]` / `#![never_panics]` `.rt` modules (zero float, zero FFI,
     `targets = ["host", "asan", "wasm32", "armv7"]`).
   - Prove termination, zero panic/OOB/integer overflow on arbitrary 188-byte TS
     input, 33-bit PCR/PTS/DTS wrap arithmetic, bounded PSI/PES assembly memory,
     the lone-surviving-clock silence-grace invariant from
     [mpegts-surviving-clock-silence.md](/quest/m1/mpegts-surviving-clock-silence.md),
     and the AVC continuation-slice reacquisition invariant from
     [mpegts-avc-continuation-slice.md](/quest/m1/mpegts-avc-continuation-slice.md).
   - Consume graduated `kodecs-h265` (and `kodecs-h264` once graduated or via
     the thin Rust shell) cleanly in `video` timing without leaking internal
     codec error types into `kodecs_mpegts::Error` (preserving any additive
     variants from [ingest-error-taxonomy.md](/quest/m2/ingest-error-taxonomy.md)).
2. **Thin Rust shell & dependency cleanup**:
   - Keep `std::time::Instant` (`demux::Arrival`), `bytes::Bytes`, `tracing`,
     and public Rust API ergonomics in thin Rust shell modules guarded with
     per-module `#[forbid(unsafe_code)]` (replacing crate-root
     `#![forbid(unsafe_code)]` if the isolated generated `mir2rs` runtime lives
     in-crate, per [rattle-port/README.md](/quest/m2/rattle-port/README.md)).
     Drop `bitstream-io`, `crc`, or `rustc-hash` where native Rattle modules
     replace them cleanly, and update `kodecs-mpegts/README.md` to document the
     Rattle MIR-proven vs tested boundary.
3. **Verification**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux, verify
     `nix develop --command just ci`, all unit/property/damage/fuzz replay tests
     (`tests/fuzz.rs`), `swole bench -p kodecs-mpegts` (`read`, `write`),
     `wasm32` compilation (if applicable to non-`Instant` core), and offline
     `cargo package` without `snek`.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes shared `snek`, R2 MIR, offline crates.io `.rs` materialization, and graduates `kodecs-h265` used by `video` timing

## Related

- [#544](https://github.com/moq-dev/kodecs/issues/544) - earlier closed proposal superseded by the Rattle-first policy
- [Preserve multi-clock silence grace for a lone surviving MPEG-TS clock](/quest/m1/mpegts-surviving-clock-silence.md) - preserve silence-grace invariant in Rattle `health`
- [Discard orphan AVC continuation slices on join or loss in kodecs-mpegts](/quest/m1/mpegts-avc-continuation-slice.md) - preserve AVC continuation-slice reacquisition in Rattle `video`
- [Expose structured error causes in kodecs-mpegts and kodecs-rtmp](/quest/m2/ingest-error-taxonomy.md) - preserve additive structured error variants if landed first
