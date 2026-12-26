# [M] Replace std::time::Instant/SystemTime in kodecs-mpegts with caller-clocked wasm32-safe time

## Goal

Make `kodecs-mpegts`'s demuxer, PCR clock recovery, release clock, multiplex
health, and damage log usable at runtime on `wasm32-unknown-unknown` without
panicking in `std::time::Instant::now()` or `std::time::SystemTime::now()`,
bringing `kodecs-mpegts` to the same caller-clocked sans-IO discipline as
`kodecs-srt`.

Non-goals: pulling `web-time` or JS/browser bindings into `kodecs-mpegts`;
changing MPEG-TS framing, PCR unwrapping math, or T-STD scheduling semantics.

## Plan

Verified defect on `origin/main`:

- `kodecs-mpegts` exposes `std::time::Instant` and `std::time::SystemTime`
  directly in its public sans-IO API:
  - `kodecs-mpegts/src/demux.rs:26-39, 79-82` (`Arrival::arrival`,
    `Arrival::sent`, `Packet::arrival`, `Packet::sent`)
  - `kodecs-mpegts/src/clock.rs:114-122` (`Pcr::arrival`, `Pcr::sent`)
  - `kodecs-mpegts/src/release_clock.rs:6, 27-29, 39, 121-123` (`ReleaseClock`)
  - `kodecs-mpegts/src/health.rs:22, 219, 498` (`Multiplex`)
  - `kodecs-mpegts/src/damage.rs:6, 14-62` (`DamageLog`)
- Although `std::time::Instant` and `std::time::SystemTime` compile on
  `wasm32-unknown-unknown`, calling `Instant::now()` or `SystemTime::now()`
  panics unconditionally at runtime (`time not implemented on this platform`),
  and `std::time::Instant` offers no constructor other than `Instant::now()`.
  As a result, no browser WASM caller can construct an `Arrival` or `Pcr` or
  drive `Demux`, `ProgramClock`, `ReleaseClock`, or `DamageLog` on
  `wasm32-unknown-unknown`.
- By contrast, `kodecs-srt` (`kodecs-srt/src/instant.rs`) already eliminated
  `std::time::Instant` in favor of a pure `Duration`-backed monotonic
  `pub struct Instant(Duration)` (`Instant::ZERO`, `Instant::from_elapsed(Duration)`),
  making the crate both `wasm32`-runnable and deterministic in tests and fuzzing.

Implementation (once `## Waiting` settles the breaking API choice and after
`kodecs-mpegts`'s native Rattle port lands per
[rattle-port/README.md](/quest/m2/rattle-port/README.md)):

1. Add a lightweight `Instant` newtype (`Instant::ZERO`,
   `Instant::from_elapsed(Duration)`, `checked_duration_since`,
   `saturating_duration_since`, `Add<Duration>`, `Sub<Instant>`) mirroring
   `kodecs-srt/src/instant.rs`, and represent optional sender wall time (`sent`)
   as `Option<Duration>` since Unix epoch (or a small `WallTime(Duration)`
   newtype) so no `std::time::Instant` or `std::time::SystemTime` remains in
   `kodecs-mpegts`'s public or internal sans-IO types.
2. Migrate `demux`, `clock`, `release_clock`, `health`, `damage`, fuzz targets,
   and unit/property tests off `std::time::Instant::now()` onto deterministic
   `Instant::from_elapsed(...)`, updating `kodecs-mpegts/MIGRATE.md` and
   `kodecs-mpegts/README.md`.
3. Add a `wasm32-unknown-unknown` compile check (and verify zero `std::time::{Instant, SystemTime}`
   references remain in `kodecs-mpegts/src/`), land with a conventional `!`
   breaking commit subject, and verify `nix develop --command just ci` and
   `just semver`.

## Waiting

- Maintainer: Should `kodecs-mpegts` take a breaking API bump (sequenced with or right after its native Rattle port) to replace `std::time::Instant` / `SystemTime` with a caller-clocked `Instant(Duration)` matching `kodecs-srt`?
  - Replace `std::time::Instant` and `Option<std::time::SystemTime>` with caller-clocked `kodecs_mpegts::Instant(Duration)` and Unix-epoch `Duration` (Recommended) - makes `Demux`, `ProgramClock`, `ReleaseClock`, `Health`, and `DamageLog` runnable on `wasm32-unknown-unknown` without JS time shims and makes tests/fuzzers deterministic, at the cost of a small breaking caller update in `moq-dev/moq`
  - Keep `std::time::Instant` / `SystemTime` and document `Demux`/`Clock`/`ReleaseClock` as native-only - avoids breaking `moq-dev/moq`, leaving browser WASM callers restricted to low-level `packet`/`psi`/`write` framing

## Hosts

- linux - `just ci` and `wasm32` checks run on Linux

## Required

- [Port kodecs-mpegts demux, mux, clocks, and T-STD scheduler to native Rattle](/quest/m2/rattle-port/kodecs-mpegts.md) - per Rattle-first policy, breaking public API changes to pure-Rust crates land after (or unified with) their native Rattle port so callers migrate once

## Related

- [Expand wasm32-unknown-unknown, simd128, no-SSE2, and FFI-stub compile gates in just/gate.just](/quest/m1/wasm32-and-cross-target-compile-gates.md) - gates `kodecs-mpegts` compilation on `wasm32-unknown-unknown`
- [Build static browser/WASM interactive demo suite for H.264, H.265, and Opus](/quest/m2/dx-and-demos/wasm-browser-demo.md) - browser WASM codec/demux consumer
