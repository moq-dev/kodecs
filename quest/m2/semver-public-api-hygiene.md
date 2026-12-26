# [M] Harden public enum non_exhaustive coverage and decouple unstable 0.x deps in alsa, rtmp, srt, and pipewire

## Goal

Prevent accidental breaking semver bumps across `kodecs-alsa`, `kodecs-rtmp`, `kodecs-srt`, and `kodecs-pipewire` by adding `#[non_exhaustive]` to extensible public error and protocol enums that currently lack it, replacing `libc::c_int` with `core::ffi::c_int` in `kodecs-alsa`'s public error enum, and removing `rand 0.10` from `kodecs-srt`'s public signatures.

Non-goals:
- Changing `kodecs-vaapi` or `kodecs-nvenc`, whose single breaking migrations are owned by `/quest/m2/hw-async-pipeline/vaapi.md` (open PR `#636`, which removes that quest) and `/quest/m2/hw-async-pipeline/nvenc.md` (open PR `#639`, which removes that quest) so `moq-video` does not take a second breaking migration; `kodecs-vaapi::encode::Config` also intentionally stays exhaustive per `#184` (`kodecs-vaapi/MIGRATE.md` 0.3 → 0.4).
- Marking genuinely closed algebraic enums `#[non_exhaustive]` (such as `kodecs-alsa::Direction`, `kodecs-h265::SliceType`, `kodecs-srt::MediaDirection`, `kodecs-v4l::m2m::Queue`, `kodecs-v4l::m2m::Dequeue`, or `kodecs-mpegts::step::Verdict`).
- Removing stable `1.x` `bytes::Bytes` from `kodecs-mpegts` or `kodecs-rtmp`.

## Plan

- **Part 1 — Add `#[non_exhaustive]` to extensible public enums and error types** (verified on `origin/main`):
  - `kodecs-alsa`: mark `Error` (`kodecs-alsa/src/error.rs:6`) `#[non_exhaustive]` and replace `libc::c_int` in `Error::Alsa(&'static str, c_int)` with `core::ffi::c_int` so `libc 0.2` does not appear in the public error signature.
  - `kodecs-rtmp`: mark `amf0::Amf0DeserializationError` (`kodecs-rtmp/src/amf0/errors.rs:6`), `amf0::Amf0SerializationError` (`kodecs-rtmp/src/amf0/errors.rs:38`), and `amf0::Value` (`kodecs-rtmp/src/amf0/deserialization.rs:8`, covering 7 of 17 AMF0 wire markers) `#[non_exhaustive]`, matching `Error`, `Limit`, and `Unsupported`.
  - `kodecs-srt`: mark `StreamIdError` (`kodecs-srt/src/options/stream_id.rs:33`), `Unsupported` (`kodecs-srt/src/packet/control/mod.rs:147`), and `access::StandardAccessControlEntry` (`kodecs-srt/src/access/mod.rs:50`) `#[non_exhaustive]`, matching the crate's other 11 public enums.
  - `kodecs-pipewire`: mark `stream::StreamState` (`kodecs-pipewire/src/stream/mod.rs:130`), `types::ObjectType` (`kodecs-pipewire/src/types.rs:8`), `spa::pod::{Value, ValueArray, ChoiceValue}`, and `spa::utils::ChoiceEnum` `#[non_exhaustive]`, matching `Error` and `NodeState`.
- **Part 2 — Decouple `kodecs-srt` from unstable `rand 0.10`**:
  - Decided 2026-12-26 (afk, /quest-afk): replace the RNG argument of `Connection::dial` and `Listener::new` with `seed: [u8; 32]`. This matches `kodecs-rtmp` and keeps `rand` private. Re-exporting `rand::CryptoRng` would still couple callers to its 0.x releases.
  - Document that every call requires fresh cryptographically secure random bytes (e.g. `rand::random()`). Reusing a seed with encryption can repeat the AES-CTR keystream. Use `fill_bytes` once per call in deterministic tests to preserve the original generator sequence. Update `moq-srt` downstream after release.
- **Release & migration discipline**:
  - Land breaking changes with conventional `!` commit subjects and update each changed crate's `MIGRATE.md` so `just semver` and `release-plz` advance `0.x` minor versions cleanly.
  - Run `nix develop --command just ci` and `nix develop --command just semver` (confirming only announced breaking changes appear).

## Related

- [Port kodecs-rtmp to native Rattle](/quest/m2/rattle-port/kodecs-rtmp.md) - future Rattle port of `kodecs-rtmp`
- [Port kodecs-srt to native Rattle](/quest/m2/rattle-port/kodecs-srt.md) - future Rattle port of `kodecs-srt`
