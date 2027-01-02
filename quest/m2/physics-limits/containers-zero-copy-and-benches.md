# [M] Eliminate container/demux copies in kodecs-mpegts and kodecs-mp4, speed up CRC-32, and add missing benches

## Goal

Eliminate verified copy, allocation, and scalar CRC-32 bottlenecks across
`kodecs-mpegts` and `kodecs-mp4` — resolving
[#1039](https://github.com/moq-dev/kodecs/issues/1039) (`kodecs-mpegts` 4-loop
demux regression), removing triple-copy video assembly in
`kodecs-mpegts/src/video.rs`, upgrading byte-at-a-time MPEG-TS CRC-32
(`psi.rt`) to slice-by-8/SIMD, and pre-sizing `kodecs-mp4/src/mux.rt` headers
while borrowing `&[Row]` instead of owned `Vec<Row>` — and close benchmark
blind spots by adding `kodecs-mp4` and `kodecs-rtsp` swole benchmarks reporting
GB/s against measured memcpy bandwidth.

Non-goals: weakening fail-closed MPEG-TS demux rollback, truncated-NAL
rejection, or MP4/RTSP hostile input validation; introducing `unsafe` in `.rt`;
or duplicating the Rust-shell port quests in `quest/m2/shrink-rust-shells/`.

## Plan

1. **Close container/protocol benchmark blind spots (`kodecs-mp4/benches/`, `kodecs-rtsp/benches/`)**:
   - Add `swole` benchmarks for `kodecs-mp4` (fMP4 fragment mux/read and
     `moov`/sample-table indexing, reporting GB/s vs memcpy bandwidth) and
     `kodecs-rtsp` (RTP H.264/H.265 FU-A depacketization + Annex B reassembly,
     reporting GB/s).
   - Profile existing `kodecs-mpegts --bench read` (`demux[loops_1]`,
     `demux[loops_4]` from `#1039`) and `--bench write` with `perf` / `swole
     inspect` on Linux.
2. **Optimize `kodecs-mpegts` hot paths & resolve `#1039`**:
   - Isolate and fix the remaining `+2.77%` `demux[loops_4]` regression from
     `#1039` with hardware counters / `swole inspect` (confirming improvement
     against pre-`#989` `30610b0a` on both `loops_1` and `loops_4`). Verified
     hot-path suspects to measure first:
     - `packet::frame` (`kodecs-mpegts/src/packet.rt:62-68`) calls
       `find_byte(0x47, ...)` on every packet even when already synced instead
       of fast-pathing `if synced && data[offset] == 0x47`.
     - `health::continuity` (`kodecs-mpegts/src/health.rt:78`) runs a 188-byte
       `duplicate(last, p)` equality check **before** checking `p[3] & 0x0f == cc`,
       and `Continuity` embeds `last: [u8; 188]` inline (~196 B/PID in
       `FxHashMap`) with a 188-byte copy on every payload packet.
     - Per-packet Rust↔Rattle boundary chatter in `Demux::next()` (including
       calling `engine::sample` even when `pkt[3] & 0x20 == 0` has no adaptation
       field; coordinate with `#1057` once cohesive demux lands).
   - Eliminate triple-copy video assembly (`kodecs-mpegts/src/video.rs:106,
     168-169`: PES payload -> `self.tail` -> `self.current` -> freeze). If
     optimizing the two `self.codec.boundary()` calls (`video.rs:129, 155`),
     preserve the exact truncated-NAL rejection invariant documented at
     `video.rs:152-155` (*"a following prefix can otherwise supply header bytes
     missing from a truncated NAL"*) with an explicit regression test; leave
     the second validation intact if profiling shows it is negligible.
   - Reuse per-batch `Vec::with_capacity(count * 188)` output buffers in
     `kodecs-mpegts/src/schedule.rs:741, 769, 1204, 1233` if profiling shows
     them taking a measurable share of write/schedule time.
   - Upgrade `kodecs-mpegts/src/psi.rt:65-73` byte-at-a-time 256-entry CRC-32
     (~3 cyc/B) to slice-by-8 (or SIMD/CLMUL where available, ~0.5 cyc/B) in
     proven native Rattle.
3. **Eliminate avoidable allocations in `kodecs-mp4` (`mux.rt`)**:
   - In `kodecs-mp4/src/mux.rt:45, 99-144`, pre-reserve `Vec` capacity with
     `try_reserve_exact` using the exact `moof` + `mdat` header size already
     computed on lines 99–103, and accept `&[Row]` instead of forcing callers
     to allocate/move an owned `Vec<Row>` (clean `0.x` API improvement if
     exposed publicly).
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records for
     changed Rattle crates.
   - Record ≥5 alternating gated A/B trials for `kodecs-mpegts` (`read`
     including `#1039` `loops_4`, `write`), `kodecs-mp4`, and `kodecs-rtsp`
     (reporting GB/s vs memcpy ceiling and allocation counts) in PR
     `## Validation`.
   - Run `nix develop --command just ci`, `just semver` on modified published
     crates, and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, hardware-counter profiling for `#1039`, `swole bench`, `just ci`, and `just rattle-package`.

## Closes

- [#1039](https://github.com/moq-dev/kodecs/issues/1039)

## Related

- [kodecs-mpegts-demux-and-health](/quest/m2/shrink-rust-shells/kodecs-mpegts-demux-and-health.md) - coordinates MPEG-TS demux Rust-to-Rattle migration
- [kodecs-mpegts-schedule-and-clock](/quest/m2/shrink-rust-shells/kodecs-mpegts-schedule-and-clock.md) - coordinates MPEG-TS scheduler Rust-to-Rattle migration
