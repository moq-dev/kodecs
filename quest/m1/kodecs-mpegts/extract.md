# [XL] Extract MoQ-independent MPEG-TS engine into kodecs-mpegts

## Goal

Extract `moq-mux`'s MoQ-independent MPEG-TS engine (packet framing, PSI/SI,
T-STD scheduler, TR 101 290 health/clocks, TS elementary wrappers, and AVC/HEVC
timing using `kodecs-h264`/`kodecs-h265`) into a sans-io `kodecs-mpegts`
workspace crate with `release = false` in `.release-plz.toml`, leaving MoQ
adapters, catalog schema, and audio ES framers in `moq-dev/moq`.

## Plan

Imported 2026-12-07 from [#218](https://github.com/moq-dev/kodecs/issues/218),
originating from [moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127).

Settled (2026-12-07, maintainer, `/quest-plan` in `moq-dev/moq` and
`/quest-import` of [#218](https://github.com/moq-dev/kodecs/issues/218)):

- ✅ Name the crate `kodecs-mpegts` (rejected: `kodecs-ts`).
- ✅ Land as a fresh crate through `kodecs`'s normal squash merge queue, keeping
  pre-split history in `moq-dev/moq` (rejected: `git filter-repo` with a
  merge-queue ruleset override).
- ✅ Keep the crate sans-io with caller-supplied `Instant` and no `kio`
  dependency, matching `kodecs-srt` (rejected: depending on `kio`).
- ✅ Include TS-spec elementary wrappers (PES reassembly, Opus-in-TS control
  header and descriptors, SCTE-35 splice timing helpers, DVB Dolby descriptors)
  and AVC/HEVC access-unit assembly plus POC proportional timing (`video.rs` and
  `video_timing.rs`) unconditionally, always depending on workspace `kodecs-h264`
  and `kodecs-h265` (rejected: optional Cargo feature matrix; keeping AVC/HEVC
  timing in `moq-mux`).
- ✅ Publish `0.1.0` right after extraction and defer internal consolidation
  ([#219](https://github.com/moq-dev/kodecs/issues/219)) to `m2` so
  `moq-dev/moq` can adopt `kodecs-mpegts` in `0.22.x-later` (rejected: blocking
  `0.1.0` on consolidation).

Scope moved from `moq-dev/moq`'s `rs/moq-mux/src/container/ts/`:

- **Packet and wire layer**: `Pid`, `StreamType`, `VersionNumber`, 188-byte
  `Framer` (preserving stride-probing rejection of 192- and 204-byte packets
  via `PacketSize` error), adaptation-field/PCR/discontinuity helpers, and
  packet/PES/section serialization (replacing `mpeg2ts`).
- **PSI / SI**: CRC-32/MPEG-2 checked PAT/PMT section parsing and encoding
  (`psi.rs`), PES header parsing and encoding with length and marker-bit
  validation (no CRC-32 on PES), `PatAssembler`, `SectionReassembler`,
  descriptors, SCTE-35 splice helpers (`adjust_splice`, `splice_lead`), and
  ETSI EN 300 468 SI sub-table identity plus SDT actual service filtering (from
  `si.rs`).
- **T-STD scheduler**: `schedule.rs` (TB/MB/EB models, `Rx`/`Rbx` leak rates,
  PCR grid, CBR null-packet padding, periodic PAT/PMT/SI repetition, Dolby
  removal timing).
- **TR 101 290 health and clocks**: `health.rs`, `mux_rate.rs`, `demux.rs`,
  `step.rs`, `unclaimed.rs`, `damage.rs`, pure-TS PID and transport-level
  TR 101 290 counters (keeping MoQ-facing report types, track names such as
  `.avc3`/`.hev1`, and publication counts in `moq-mux`), `PtsUnwrap`, PCR
  `Sample`/`locate`/`splice`/`Placement`, `Liveness`, and PCR run-timing
  recovery (`release_clock.rs` without `moq_mux::container::Frame`).
- **TS elementary wrappers and AVC/HEVC timing**: PES reassembly plus partial
  header buffering, Opus-in-TS control header/descriptors, DVB Dolby
  descriptors, and `video.rs` plus `video_timing.rs` using workspace
  `kodecs-h264` and `kodecs-h265`.
- **Unit tests**: move pure-TS unit tests (`schedule`, `health`, `psi`,
  `mux_rate`, `step`, `video`, `video_timing`, and non-MoQ parser/muxer tests)
  with the code. Broadcast round-trip integration tests stay in `moq-dev/moq`.

Non-goals (stay in `moq-dev/moq`):

- `catalog.rs` (`Mpegts`, `Ext`, Hang/MSFTS catalog schema).
- `follower.rs`, `republish.rs`, `release.rs` (MoQ identity following,
  `origin::Route`, `jitter::Buffer`, `kio::clock::Sleep`).
- MoQ adapter shells of `Import`, `Programs`, `Export`, `Passthrough`,
  `si::Capture`/`si::Snapshot`, and MoQ report types carrying track names
  (`stats::Report`, `stats::Snapshot`/`Stream` track suffixes and publication
  counts).
- Audio ES framers (`FramedStream` for ADTS/MP2/AC-3/E-AC-3).

Workspace and sync requirements:

- Verify all six prerequisite `m3` TS PRs in `moq-dev/moq` (`#10979`, `#10980`,
  `#10982`, `#10985`, `#10986`, `#10987`) are ancestors of the `moq-dev/moq`
  `main` commit extracted from, and record that exact commit SHA in the
  extraction PR description and in a comment on
  [#218](https://github.com/moq-dev/kodecs/issues/218) so `moq-dev/moq`'s
  adoption quest can audit `git log <sha>..HEAD -- rs/moq-mux/src/container/ts/`.
- Add `kodecs-mpegts` to workspace `members` and `default-members` in
  `Cargo.toml`, document it in `README.md` as `Pending first release`, and add
  `[[package]] name = "kodecs-mpegts" release = false` to `.release-plz.toml`.

## Waiting

- moq-dev/moq: wait for the three remaining prerequisite `m3` TS PRs to merge to
  `main` ([moq-dev/moq#10979](https://github.com/moq-dev/moq/pull/10979),
  [moq-dev/moq#10982](https://github.com/moq-dev/moq/pull/10982), and
  [moq-dev/moq#10987](https://github.com/moq-dev/moq/pull/10987); `#10980`,
  `#10985`, and `#10986` are already merged). Check with
  `gh pr view <num> -R moq-dev/moq --json state` returning `MERGED` for all
  three.

## Related

- [crates.io trusted publisher](/quest/m1/kodecs-mpegts/trusted-publisher.md) - publishes `0.1.0`, enables trusted publishing, and closes `#218`
