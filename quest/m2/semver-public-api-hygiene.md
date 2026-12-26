# [M] Harden public enum non_exhaustive coverage and decouple unstable 0.x deps in alsa, rtmp, srt, and pipewire

## Goal

Prevent accidental breaking semver bumps across `kodecs-alsa`, `kodecs-rtmp`, `kodecs-srt`, and `kodecs-pipewire` by adding `#[non_exhaustive]` to extensible public error and protocol enums that currently lack it, replacing `libc::c_int` with `core::ffi::c_int` in `kodecs-alsa`'s public error enum, and settling how `kodecs-srt` isolates its public signatures from `rand 0.10`.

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
- **Part 2 — Decouple `kodecs-srt` from unstable `rand 0.10`** (subject to the `## Waiting` choice below):
  - `Connection::dial` (`kodecs-srt/src/connection/mod.rs:247`) and `Listener::new` (`kodecs-srt/src/listener/mod.rs:228`) accept `&mut (impl rand::CryptoRng + ?Sized)` (`rand = "0.10.1"`) solely to seed `kodecs-srt`'s internal `ChaCha12Rng` (`kodecs-srt/src/rng.rs:18-20`), coupling `kodecs-srt`'s public API to `rand`'s `0.x` semver line.
- **Release & migration discipline**:
  - Land breaking changes with conventional `!` commit subjects and update each changed crate's `MIGRATE.md` so `just semver` and `release-plz` advance `0.x` minor versions cleanly.
  - Run `nix develop --command just ci` and `nix develop --command just semver` (confirming only announced breaking changes appear).

## Waiting

- Maintainer: How should `kodecs-srt` decouple `Connection::dial` and `Listener::new` from `rand 0.10`'s `CryptoRng` trait?
  - Replace `rng: &mut (impl CryptoRng + ?Sized)` with `seed: [u8; 32]` (Recommended) - `kodecs-srt/src/rng.rs` only draws seed bytes once into its internal `ChaCha12Rng`; taking `[u8; 32]` removes `rand` from the public API permanently and aligns with the future sans-IO Rattle port (requires updating `moq-srt` in `moq-dev/moq` after release).
  - Re-export `pub use rand::CryptoRng;` and keep the existing trait parameter - avoids downstream caller changes now, but every future `rand` `0.x` release remains a breaking bump.

## Related

- [Port kodecs-rtmp to native Rattle](/quest/m2/rattle-port/kodecs-rtmp.md) - future Rattle port of `kodecs-rtmp`
- [Port kodecs-srt to native Rattle](/quest/m2/rattle-port/kodecs-srt.md) - future Rattle port of `kodecs-srt`
