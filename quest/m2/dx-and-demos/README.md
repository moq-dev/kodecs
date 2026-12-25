# Developer experience, cold-start docs, benchmarks, and WASM demos

## Goal

Make `kodecs`'s published crates self-explanatory for both engineers and cold-start coding agents, polish crates.io and docs.rs metadata, publish reproducible native and WASM benchmark/quality/size numbers, gate `wasm32-unknown-unknown` builds for pure-Rust codecs, and ship a static browser/WASM interactive demo suite—without adding C build requirements, breaking public APIs, duplicating tracked work, or growing Nightly CI time.

Non-goals: breaking public API changes (covered by `/quest/m2/kodecs-h264-api-spike.md`; `kodecs-mpegts::demux::Arrival` keeps `std::time::Instant`), duplicating `#467` (`default-features = false` on `kodecs-vaapi`/`kodecs-mpegts`'s `kodecs-h264` dep in `/quest/m1/dev-shell-verus-and-platforms.md`), adding scheduled Nightly benchmark workloads (Nightly owns `.github/workflows/nightly.yml` in `m0`), or publishing standalone npm WASM packages ahead of `moq-dev/moq`'s `quest/0.24/replace-libav-with-kodecs-wasm.md`.

## Plan

All children except the browser demo land independently in parallel under `m2` with no cross-child blockers; `wasm-browser-demo.md` builds on `wasm32-compile-gate.md`'s Nix target setup and waits on the native Rattle ports of `kodecs-h265`, `kodecs-h264`, and `kodecs-opus`.

Shared verification rules for every child:

- Keep public Rust APIs non-breaking (`just semver` green for any crate manifest or source change).
- Keep `just ci` green (`nix develop --command just ci`) without adding new dependencies to root `Cargo.lock` for isolated demo tooling.
- Keep `kodecs-h264`'s proof surface (Verus, or Rattle MIR proofs once ported) and clean-room rules (`AGENTS.md`) intact.
