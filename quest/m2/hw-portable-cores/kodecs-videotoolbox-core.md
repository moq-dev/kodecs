# [S] Port kodecs-videotoolbox portable framing, config, stream, and reorder logic into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-videotoolbox` (`framing.rs` 494
LOC Annex-B/AVCC/HVCC parameter-set framing, `config.rs` 247 LOC, `stream.rs`
86 LOC decoder state, `order.rs` 50 LOC reorder buffer, `sink.rs` 64 LOC
callback state) into a proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only
the thin Apple `VideoToolbox`/`CoreVideo`/`CoreMedia` FFI shell in `apple/*`
for [videotoolbox-driver](/quest/m3/hw-rattle-drivers/videotoolbox-driver.md).

Non-goals: rewriting `apple/{encode,decode,pixel,mod}.rs` `objc2-*` calls
(owned by
[videotoolbox-driver](/quest/m3/hw-rattle-drivers/videotoolbox-driver.md));
changing public API conventions settled in
[align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md).

## Plan

1. **Add `kodecs-videotoolbox` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port `framing.rs` (Annex-B <-> AVCC/HVCC conversion, strict parameter-set
     extraction over `kodecs-h264` and `kodecs-h265`), `config.rs`,
     `stream.rs`, `order.rs`, and `sink.rs` pure state transitions into `.rt`.
   - Update `quest.toml` so `rattle`, `rattle-package`, and `miri-videotoolbox`
     cover the new `.rt` core.
2. **Verify**:
   - Run `just rattle-prove` on Linux or ARM64 macOS and commit
     `kodecs-videotoolbox/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-videotoolbox`,
     `just rattle-package kodecs-videotoolbox`, and `just videotoolbox` on
     macOS (plus `--include-ignored` on Apple Silicon where available).

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-videotoolbox`, and `just rattle-package kodecs-videotoolbox`.
- macos - run `just videotoolbox` to verify Apple framework compilation and hardware tests.

## Required

- [h264-library-entry](/quest/m1/h264-library-entry.md) - provides `kodecs-h264/src/lib.rt` needed by `framing.rs` in `.rt`
- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - settles `framing.rs` H.265 `Units` usage and pre-0.1.0 API conventions first

## Related

- [videotoolbox-driver](/quest/m3/hw-rattle-drivers/videotoolbox-driver.md) - Phase 2 rewrite of `apple/*` into Rattle + C/ObjC shim
- [kodecs-videotoolbox-trusted-publisher](/quest/m2/kodecs-videotoolbox-trusted-publisher.md) - `0.1.0` publish
