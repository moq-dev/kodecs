# [S] Port kodecs-mediafoundation portable policy, framing, and validation logic into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-mediafoundation` (`policy.rs` 376
LOC framing, capability, and reorder decisions, plus portable config and plane
validation in `lib.rs` 289 LOC) into a proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only
the Windows Media Foundation / D3D11 COM shell in `mf/*` for
[mediafoundation-driver](/quest/m3/hw-rattle-drivers/mediafoundation-driver.md).

Non-goals: rewriting `mf/{encode,decode,d3d11,events,mod}.rs` Windows COM
calls (owned by
[mediafoundation-driver](/quest/m3/hw-rattle-drivers/mediafoundation-driver.md));
conflicting with
[mediafoundation-uninit-ub](/quest/m1/mediafoundation-uninit-ub.md).

## Plan

1. **Add `kodecs-mediafoundation` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port `policy.rs` (H.264/H.265 Annex-B/parameter-set policy, reorder/drain
     decisions, error classification) and portable config/NV12-buffer bounds
     validation from `lib.rs` into `.rt`.
   - Keep `mediafoundation_policy` fuzz target exercising the `.rt` core, add
     a `kodecs-mediafoundation` two-width Miri entry to `just/gate.just` and
     `quest.toml` (`[tests.miri-mediafoundation]`), and update `quest.toml`
     (`rattle`, `rattle-package`).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-mediafoundation/mir/`
     records.
   - Run `nix develop --command just ci`, `just miri kodecs-mediafoundation`,
     `just rattle-package kodecs-mediafoundation`, and live Windows tests where
     a Windows host is available.

## Hosts

- linux - run `just rattle-prove`, `just ci` (including `x86_64-pc-windows-gnu` clippy), `just miri kodecs-mediafoundation`, and `just rattle-package kodecs-mediafoundation`.
- windows - run `just ci` and live Media Foundation hardware tests.

## Required

- [h264-library-entry](/quest/m1/h264-library-entry.md) - provides `kodecs-h264/src/lib.rt` needed by `policy.rs` in `.rt`
- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - settles `policy.rs` H.265 `Units` usage and pre-0.1.0 API conventions first

## Related

- [mediafoundation-uninit-ub](/quest/m1/mediafoundation-uninit-ub.md) - `m1` COM buffer UB fix in `mf/*`
- [mediafoundation-driver](/quest/m3/hw-rattle-drivers/mediafoundation-driver.md) - Phase 2 rewrite of `mf/*` into Rattle + COM shim
- [kodecs-mediafoundation-trusted-publisher](/quest/m2/kodecs-mediafoundation-trusted-publisher.md) - `0.1.0` publish
