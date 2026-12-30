# [S] Harden pre-release error enums, hide draft H.265 CTU AST, and gate kodecs-webrtc session semver

## Goal

Prevent gratuitous breaking `0.x` bumps and premature public API lock-in before
the next crates.io releases: add `#[non_exhaustive]` to the exhaustive public
error enums in `kodecs-webrtc`, `kodecs-h265`, and `kodecs-rtsp`, mark
`kodecs-h265::decode`'s pre-decoder CTU AST `#[doc(hidden)]` until the real
`Decoder` ships, and check `kodecs-webrtc`'s `session` feature in
`.release-plz.toml`, `just semver`, and diff-scoped `just ci` semver checks,
closing [#886](https://github.com/moq-dev/kodecs/issues/886).

Non-goals: building HEVC pixel reconstruction (owned by
[h265-software-decoder](/quest/m2/h265-software-decoder/README.md)); publishing
`kodecs-webrtc 0.1.0` to crates.io (maintainer first-publish step after this
lands); removing `kodecs-mp4`'s `Mux::mp4_atom` or `kodecs-h265`'s
`Tools::FALLBACK` / `framerate(0)` fallback (owned by
[delete-compat-crutches](/quest/m2/delete-compat-crutches.md)).

## Plan

Decided 2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Add `#[non_exhaustive]` to
  `kodecs-webrtc::{Error, SdpError, SessionError, SessionFailure}`,
  `kodecs-h265::{ParseError, WriteError}`, and `kodecs-rtsp::Error`, hide
  `kodecs-h265::decode`'s raw CTU AST behind `#[doc(hidden)]` until
  [loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md)
  exposes the stable `Decoder` API, and gate `kodecs-webrtc`'s `session` feature
  in semver checks (closing `#886`) — landing while `kodecs-h265` and
  `kodecs-rtsp` already carry unreleased breaking bumps in `#843` and before
  `kodecs-webrtc 0.1.0` publishes so we avoid back-to-back breaking bumps
  (rejected: keeping `kodecs-h265::decode`'s internal CTU AST public in `0.7.0`;
  fixing only `kodecs-webrtc` while leaving `kodecs-h265` and `kodecs-rtsp`
  error enums exhaustive).

1. **Mark public error enums `#[non_exhaustive]`**:
   - `kodecs-webrtc`: add `#[non_exhaustive]` to `Error`
     (`kodecs-webrtc/src/wire.rt:2`), `SdpError` (`kodecs-webrtc/src/sdp.rt:10`),
     `SessionError` (`kodecs-webrtc/src/session.rs:23`), and `SessionFailure`
     (`kodecs-webrtc/src/session.rt:7`, re-exported at
     `kodecs-webrtc/src/session.rs:10` as the payload of `SessionError::Failed`),
     matching `kodecs-h264/src/error.rt:2` which proves `mir2rs` preserves
     `#[non_exhaustive]` on `.rt` enums.
   - `kodecs-h265`: add `#[non_exhaustive]` to `ParseError`
     (`rattle/kodecs_h265/src/error.rt:3`, or `kodecs-h265/` if unified first)
     and `WriteError` (`rattle/kodecs_h265/src/write.rs:86`), updating
     `MIGRATE.md` with the breaking note (note `kodecs-h265` already has an
     unreleased breaking commit `#870` on `main`).
   - `kodecs-rtsp`: add `#[non_exhaustive]` to `Error`
     (`kodecs-rtsp/src/wire.rt:3`) and document it in `kodecs-rtsp/MIGRATE.md`
     (note `kodecs-rtsp` already has unreleased breaking `Error::OutOfMemory`
     from `#820` on `main`; use a conventional `!:` / `BREAKING CHANGE:` commit
     so `just semver` and `release-plz` classify the bump cleanly).
   - Update any in-workspace exhaustive `match` arms over those enums (if any)
     and add a compile-fail doctest or test note where helpful.
2. **Hide `kodecs-h265::decode`'s pre-decoder CTU AST until `Decoder` ships**:
   - In `rattle/kodecs_h265/src/lib.rs:51-53`, mark `pub mod decode;` as
     `#[doc(hidden)]` (still gated on `#[cfg(feature = "decode")]`) and remove
     the premature public doc-example advertising `decode::CodingTreeUnit`,
     `decode::Picture`, and `decode::SliceData` as stable public API (note in
     `kodecs-h265`'s `README.md` / `Cargo.toml` feature comment that `decode`
     currently builds internal CABAC/CTU syntax plumbing for the in-progress
     software decoder and is not yet a stable public API).
   - Keep `kodecs-h264-reference/src/h265_intra.rs`, `kodecs-h265`'s own tests,
     and `kodecs-h265/fuzz/fuzz_targets/h265_decode.rs` building and passing
     unchanged through `#[doc(hidden)]`.
   - Keep `Sps::check_decoder_scope` either behind `#[doc(hidden)]` or on
     `decode` so `kodecs-h265`'s default-feature API has no premature
     half-decoder surface.
3. **Check `kodecs-webrtc`'s `session` feature in semver tooling (`#886`)**:
   - Update `.release-plz.toml` to check `session` on `kodecs-webrtc`
     (`semver_check_features = [["default"], ["session"]]` on `kodecs-webrtc`'s
     `[[package]]` entry), update the workspace comment explaining that
     `internals` and `fuzz` carry no semver promise while public opt-in API
     features like `kodecs-webrtc/session` do, and update `.release-plz.toml:22`'s
     first-publish instructions to say "remove `release = false` (deleting the
     `[[package]]` entry only if it holds no other settings)" so publishing
     `kodecs-webrtc 0.1.0` does not accidentally drop `semver_check_features`.
   - Update `just/nightly.just`'s `semver` recipe (and `just/gate.just`'s
     diff-scoped semver check if
     [mechanical-lints-and-semver-gate](/quest/m1/mechanical-lints-and-semver-gate.md)
     has already landed) so `kodecs-webrtc` is checked with `--features session`
     in addition to `--default-features` once published (and verify the feature
     selector syntax locally via `cargo semver-checks --help` / dry check).
4. **Verification**:
   - Run `just rattle-prove` on Linux for the `.rt` enum attribute updates
     (`kodecs-webrtc`, `kodecs-h265`, `kodecs-rtsp`) and commit refreshed `mir/`
     records.
   - Run `nix develop --command just ci`, `just rattle-package`,
     `cargo test -p kodecs-webrtc --all-features`,
     `cargo test -p kodecs-h265 --all-features`, and `just semver` (confirming
     no unannounced breaks remain).

## Hosts

- linux - refresh `mir/` records and run `just ci`, `just rattle-package`, and `just semver`.

## Closes

- [#886](https://github.com/moq-dev/kodecs/issues/886)

## Related

- [mechanical-lints-and-semver-gate](/quest/m1/mechanical-lints-and-semver-gate.md) - adds diff-scoped semver checks to `just ci` (open PR `#863`)
- [delete-compat-crutches](/quest/m2/delete-compat-crutches.md) - also makes a breaking `kodecs-h265` API cleanup (`NonZeroU32` framerate, `Tools::FALLBACK`)
- [loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md) - exposes the stable public `kodecs_h265::Decoder` API
- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - may move `rattle/kodecs_h265` to `kodecs-h265/`
