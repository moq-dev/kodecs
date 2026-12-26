# [L] Port kodecs-rtmp wire layer and session state machines to native Rattle

## Goal

Graduate `rattle/kodecs_rtmp_wire` (AMF0, handshake, chunk header/decoder,
serializer) from `kixel-ai/rattle2` and port `kodecs-rtmp`'s message codecs,
Enhanced RTMP capabilities, client/server session state machines, and sans-IO
`Io` core to proven `#![total]` / `#![never_panics]` native Rattle behind a
thin Rust API shell, preserving wire conformance, `klaw` model checks, FFmpeg
interop, MIT upstream notices (`rml_rtmp`/`rml_amf0`), and offline crates.io
`.rs` builds.

Non-goals: rewriting `ChunkDeserializer` for 9–13× chunked receive speed or
breaking `Io::outgoing` to vectored TX
([kodecs-rtmp-throughput.md](/quest/m2/kodecs-rtmp-throughput.md) builds on
this port directly in Rattle).

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Graduate `rattle/kodecs_rtmp_wire` and port `kodecs-rtmp`'s session layer
  to native Rattle before rewriting chunk deserialization and vectored TX in
  [kodecs-rtmp-throughput.md](/quest/m2/kodecs-rtmp-throughput.md).

Implementation:

1. **Graduate `rattle/kodecs_rtmp_wire`**:
   - Graduate `amf0.rt`, `chunk.rt`, `header.rt`, `serializer.rt`, and
     `handshake.rt` from `kixel-ai/rattle2` into `kodecs-rtmp` (preserving the
     serializer backward-timestamp Type 0 fallback and Type 0 -> Type 2 interop
     hardening from
     [the completed RTMP chunk timestamp conformance PR](https://github.com/moq-dev/kodecs/pull/612)
     and [kixel-ai/rattle2#381](https://github.com/kixel-ai/rattle2/issues/381); if
     [kodecs-rtmp-drop-fp9-handshake.md](/quest/m2/kodecs-rtmp-drop-fp9-handshake.md)
     has already landed, drop `sha256.rt` and Flash Player 9 HMAC support during
     graduation so the simple handshake stays small and `rind` stays gone).
   - Keep `targets = ["host", "asan", "wasm32", "armv7"]` clean in `snek.toml`
     (matching `kodecs_rtmp_wire`'s existing 32-bit-clean MIR).
2. **Port messages, capabilities, and session state machines**:
   - Port `kodecs-rtmp/src/{messages/*,capabilities.rs,connection.rs,client/*,server/*,drive/*,io.rs}`
     to proven `#![total]` / `#![never_panics]` `.rt` modules enforcing
     `MAX_STREAMS = 256`, `MAX_ASSEMBLY`, `MAX_INPUT`, and the pending-reply and
     `connect`-description bounds from
     [rtmp-adversarial-bounds.md](/quest/m1/rtmp-adversarial-bounds.md) (as well
     as any additive error taxonomy from
     [ingest-error-taxonomy.md](/quest/m2/ingest-error-taxonomy.md)) directly in
     proven MIR.
   - Keep `bytes::Bytes`, RNG injection, and public Rust API types/traits in
     thin Rust shell modules guarded with per-module `#[forbid(unsafe_code)]`
     (replacing crate-root `#![forbid(unsafe_code)]` if the isolated generated
     `mir2rs` runtime lives in-crate, per
     [rattle-port/README.md](/quest/m2/rattle-port/README.md)), updating
     `kodecs-rtmp/README.md` to document the Rattle MIR-proven vs tested
     boundary (and retiring `rml_rtmp`/`rml_amf0` upstream-sync code tracking
     once ported while retaining the MIT notice where derived).
3. **Verification & shadow retirement**:
   - Migrate unique `rattle2/parity/kodecs` RTMP vectors into permanent tests,
     verify `nix develop --command just ci`, `klaw` history/session models,
     `nix develop --command just interop` against FFmpeg, fuzz replay,
     `swole bench -p kodecs-rtmp` (confirming no throughput regression before
     `kodecs-rtmp-throughput.md`), and offline `cargo package` without `snek`.
   - File retirement of `rattle/kodecs_rtmp_wire` and the RTMP half of
     `parity/kodecs` in `kixel-ai/rattle2`.

## Hosts

- linux - `just ci`, `just interop`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes shared `snek`, R2 MIR, and offline crates.io `.rs` materialization

## Related

- [Completed RTMP chunk serializer backward-timestamp wrapping and Type 0 to Type 3 interop](https://github.com/moq-dev/kodecs/pull/612) - preserve serializer backward-timestamp Type 0 fallback and Type 0 -> Type 2 hardening in graduated `kodecs_rtmp_wire`
- [kixel-ai/rattle2#381](https://github.com/kixel-ai/rattle2/issues/381) - upstream `kodecs_rtmp_wire` chunk timestamp fix
- [Rewrite kodecs-rtmp chunk deserializer and replace Io::outgoing with zero-copy vectored TX](/quest/m2/kodecs-rtmp-throughput.md) - gated on this port
- [Drop Flash Player 9 HMAC handshake and rind dependency from kodecs-rtmp](/quest/m2/kodecs-rtmp-drop-fp9-handshake.md) - simplifies handshake surface if landed first
- [Bound kodecs-rtmp per-read reply amplification and fix connect description overflow](/quest/m1/rtmp-adversarial-bounds.md) - preserve reply and `connect` description bounds in Rattle
- [Expose structured error causes in kodecs-mpegts and kodecs-rtmp](/quest/m2/ingest-error-taxonomy.md) - preserve additive `Error::Limit` variants if landed first
- [Extract sans-IO kodecs-flv](/quest/m2/kodecs-flv.md) - sibling Rattle container sharing FLV tag / AMF0 script-tag concepts
