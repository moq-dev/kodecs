# [S] Graduate kodecs-h265 software decode to a semver-checked public API

## Goal

Graduate `kodecs-h265`'s opt-in `decode` feature from an un-semver-checked,
`#[doc(hidden)]`-backed module (`kodecs-h265/src/lib.rs:51-56`, excluded from
`.release-plz.toml` semver sets) to a documented, misuse-proof, semver-checked
public API (`semver_check_features = [["default"], ["decode"]]`), add
`kodecs-h265` decode timing rows to `BENCHMARKS.md` against FFmpeg, and keep
`decode` opt-in so syntax/DPB-only hardware consumers stay lean.

Non-goals: enabling `decode` in `kodecs-h265`'s default features (hardware
crates like `kodecs-vaapi`, `kodecs-nvenc`, `kodecs-vkvideo`,
`kodecs-mediacodec`, `kodecs-mediafoundation`, and `kodecs-videotoolbox` depend
on syntax + `dpb` only); adding 10-bit / Main10 or software H.265 encoding; or
duplicating decoder buffer pooling / `avx2 = "leaves"` size work (planned in PR
`#1005`'s `h265-decoder-pooling-and-size-budgets`).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Graduate `kodecs-h265`'s `decode` feature to a semver-checked public API
  once PR `#1005`'s `h265-decoder-pooling-and-size-budgets` lands, keeping it
  opt-in behind `features = ["decode"]` so hardware backends pay zero decoder
  compile/binary cost (rejected: leaving `decode` permanently outside semver
  and `BENCHMARKS.md`; enabling `decode` by default).

1. **Audit and polish the public `decode` API surface**:
   - Inspect `kodecs-h265/src/lib.rs:51-56` and `kodecs-h265/src/decode/`
     (`Decoder`, `AccessUnit`, `DecodedPicture`, `PlaneRef`, `Yuv420`,
     `DecodeError`) against `kodecs-h264`'s decoder API conventions and
     `llms.txt`:
     - Ensure every public error and struct uses `#[non_exhaustive]` where
       extensible, forbids panics on hostile inputs, keeps internal kernels
       private/hidden (`decode` stays private except the intentional public
       exports, or exposes clean `pub mod decode` docs without leaking kernel
       internals), and has rustdoc examples tested by `just doctest`.
     - Verify `kodecs-h265/Cargo.toml` docs.rs metadata enables `decode` so
       docs.rs renders the decoder API cleanly.
2. **Add `["decode"]` to semver feature sets**:
   - Add `[[package]] name = "kodecs-h265" semver_check_features = [["default"], ["decode"]]`
     to `.release-plz.toml` (and root `snek.toml` `[release]` if
     [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
     or
     [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
     has landed; update `snek-release-plan-shadow.md` if not yet landed).
   - Update `README.md`, `kodecs-h265/README.md`, and `llms.txt` to document
     the graduated `decode` API and its exact scope (progressive 8-bit 4:2:0
     Main profile, 136/136 ITU-T H.265.1 conformance).
3. **Add `kodecs-h265` decode timing to `scripts/bench-report.sh` and `BENCHMARKS.md`**:
   - Wire `kodecs-h264-reference/benches/h265_decode.rs` into
     `scripts/bench-report.sh` so `BENCHMARKS.md` tracks `kodecs-h265` vs
     FFmpeg decode timing alongside H.264 and Opus.
4. **Verify**:
   - Confirm PR `#1005`'s `h265-decoder-pooling-and-size-budgets` has landed so
     `BENCHMARKS.md` and size budgets reflect pooled buffers and
     `avx2 = "leaves"`.
   - Run `nix develop --command just ci`, `just reference` (136/136 ITU-T
     H.265.1 conformance), `just semver kodecs-h265`, and
     `just rattle-package kodecs-h265`.

## Waiting

- moq-dev/kodecs: land the `h265-decoder-pooling-and-size-budgets` work planned in PR `#1005` before putting `["decode"]` under semver checks and recording `BENCHMARKS.md` rows; verify `kodecs-h265/snek.toml` uses `avx2 = "leaves"` and decoder buffer pooling has landed on `main`.

## Hosts

- linux - run `just reference`, `just semver kodecs-h265`, `just rattle-package kodecs-h265`, `scripts/bench-report.sh`, and `just ci`.

## Related

- [#1005](https://github.com/moq-dev/kodecs/pull/1005) - plans `h265-decoder-pooling-and-size-budgets` ahead of API graduation
- [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md) - mirrors `kodecs-h265` semver feature sets in root `snek.toml`
