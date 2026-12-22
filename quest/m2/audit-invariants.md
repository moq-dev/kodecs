# [L] Audit invariants

## Goal

Audit repository invariants, Verus proofs, differential harnesses, and hardware/vivid test coverage, plan follow-up verification work, and update the baseline for the next run.

## Plan

Baseline from the [2026-12-20 audit](https://github.com/moq-dev/kodecs/pull/416)
of [main](https://github.com/moq-dev/kodecs/commit/174b45eeee24f6e74310c3de8fafa3815e2d0d64).

- Run `just verify` on Linux. Verus verified 407 items in `kodecs-h264/verify`
  against the crate's own syntax and decoder sources, including the three-byte
  CAVLC lookahead in `syntax/bits.rs`. Check the proof boundary in
  `decode/mod.rs` and `decode/mc.rs`. It covers the parsers including CAVLC,
  picture sizing, reference management and the caller's memory footprint for
  motion compensation. CABAC, deblocking (including register-only NEON/SSE2
  transpose intrinsics), the encoder and kernel outputs rely on tests.
- Check all available motion compensation kernel sets against the 99 ITU streams
  in `kodecs-h264-harness`, where `conformance.rs` freezes `in_scope` and checks
  output picture IDs against `order.txt`. The `kernels` fuzz target compares
  against scalar Rust with guard pages around the buffers. `just reference`
  replays FFmpeg and OpenH264 conformance, benchmark captures, H.264/H.265
  differential corpora and encoder reconstruction checks.
- Compare both Rust Opus tiers bit for bit with pinned scalar C libopus 1.6.1
  for both float and signed 16-bit PCM (`soft_clip`, channel mapping, hostile
  packets, extreme gains and DTX). The harness also checks C SIMD with
  `Oracle::Close` (including the AArch64 contracted baseline). `opus_decode` and
  `opus_encode` fuzz targets interleave float and signed 16-bit PCM;
  `nan-multiframe` guards NaN peak energy in multiframe packets. Require equal
  sample counts even for concealment and silence, check final ranges per packet
  and run `opus_compare` on the RFC 8251 vectors.
- Feed one RTMP reader the writer's packets in order (including dropped video
  before a chunk size change, timestamp wrap and empty bodies) and check the
  independent writer in `rtmp_chunk`. Klaw 0.6 bounded `klaw::history` models
  now cover RTMP client/server/pair sessions (with lifecycle gaps closed), SRT
  listener handshakes and encrypted caller/listener connections (full released
  payloads checked), and VA-API H.264/H.265 DPBs, alongside SRT's `klaw::checker`
  models for key rotation, shutdown (including close cause and playout hold) and
  ARQ. `srt_connection` and `srt_caller` fuzz targets also exercise refused
  retransmissions via `next_packet_with`. Run `just interop` against FFmpeg and
  libsrt (6 RTMP and 12 SRT cases, including 5% bidirectional loss recovery,
  minimum listener AES key size and tail playout on immediate close).
- Run `just nvidia` on hardware (passed 4/4 on `nixos`'s RTX 3070 Ti on
  identical `kodecs-nvenc` sources: three NVENC ownership tests and the NVDEC
  symbol check; mock tests also check foreign-session buffer refusal). Run
  `just vaapi` on Intel or AMD where available (passed 37/37 on `fedora`'s AMD
  Radeon 610M / Mesa 26.3.1 `radeonsi`; mock, `vaapi_h264`/`vaapi_h265` fuzz
  with `failing-units-queue-surfaces` and the two DPB history models run without
  a GPU; Intel iHD H.265 low-QP regression size is tracked in
  [#379](https://github.com/moq-dev/kodecs/issues/379)).
- Check `just v4l2` on vivid. All four tests passed in the hosted
  [V4L2](https://github.com/moq-dev/kodecs/actions/runs/50628842081/job/156222799640)
  and [Sanitizers](https://github.com/moq-dev/kodecs/actions/runs/50628842081/job/156222799613)
  jobs on identical `kodecs-v4l`, `kodecs-alsa` and `kodecs-pipewire` sources.
  They exercise format negotiation, mmap restart, timeout recovery, exclusive
  queue ownership and PipeWire's fd-limit path under LSan.
- Check `just miri` for offline ALSA, PipeWire, VA-API and NVENC coverage (plus
  the seven intentional retention leaks run separately with `-Zmiri-ignore-leaks`).
  Opus's one unsafe call dispatches to AVX2 after feature detection and runs
  outside Miri. Compare all 19 targets in `.github/workflows/fuzz.yml` with
  their regression replay tests (`kodecs-mpegts` proptest and fuzz targets are
  tracked under `/quest/m2/kodecs-mpegts/`).
- These libraries keep stream state in memory. Recheck if a crate gains a
  persistent store. Use the 2026-12-20 [code audit](/quest/m2/audit-code.md#test-coverage)
  (78.8% workspace line coverage across all 14 crates, 1,037 passed / 63 ignored)
  for line coverage. Check the ignored hardware and vivid cases separately.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Move from `m3` to `m2` alongside the other recurring audits (rejected: leaving in `m3`).

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Hosts

- linux - run Verus, VA-API, and NVIDIA tests here and check vivid locally or in the hosted Nightly on matching sources

## Scheduled

- 2027-01-20 - one month after the previous run
