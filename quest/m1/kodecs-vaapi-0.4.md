# [M] Ship kodecs-vaapi 0.4: named Config, typed decode_exported error, cloneable Display

## Goal

Ship `kodecs-vaapi` 0.4 with named `encode::Config` construction, typed
decode-vs-export errors on `decode_exported` and `flush_exported` (preserving
decoded frames when export fails), and a cloneable `Display` handle hiding
`Arc<Display>`, so callers avoid positional-argument mistakes, zero-copy
fallback bugs, and `Arc` plumbing. Non-goal: converting other `anyhow` APIs or
changing hardware codec behavior.

## Plan

Settled decisions (2026-12-06, `/quest-import` of
[#109](https://github.com/moq-dev/kodecs/issues/109),
[#129](https://github.com/moq-dev/kodecs/issues/129),
[#146](https://github.com/moq-dev/kodecs/issues/146)):

- `encode::Config`: ✅ drop `#[non_exhaustive]` and remove the 5-argument
  positional `Config::new` to restore 0.2's plain named struct literal,
  matching `decode::Config` and the 2026-12-05 decision in
  [moq-dev/moq#10380](https://github.com/moq-dev/moq/pull/10380) (rejected:
  keeping `#[non_exhaustive]` with a smaller `Config::new(width, height,
  framerate)` or builder/setters; accepting 0.3 as is). Culprit PR:
  [#107](https://github.com/moq-dev/kodecs/pull/107).
- `decode_exported` / `flush_exported`: ✅ return typed `DecodeExportedError`
  (`Decode(anyhow::Error)` / `Export(ExportError)`) and `ExportError`
  (`Sync(VaError)`, `ExportPrime(VaError)`, `UnexpectedFourcc(u32)`), and leave
  `self.ready` intact on export failure so callers can drain already-decoded
  pictures through CPU download without losing the keyframe (rejected: draining
  `self.ready` before export as today, which drops decoded pictures on export
  failure; non-breaking `anyhow` downcast). Culprit PR:
  [#106](https://github.com/moq-dev/kodecs/pull/106) (0.2.1 failing access
  units on malformed NAL units exposed the conflated error).
- `Display` handle: ✅ bundle hiding `Arc<Display>` behind a cheap-clone
  `Display` into the same 0.4 breaking release (rejected: skipping the `Display`
  refactor to avoid call-site churn). Culprit PR:
  [#105](https://github.com/moq-dev/kodecs/pull/105) added
  `encode::probe(&Arc<Display>)`, diverging from `decode::probe(&Display)` and
  `vpp::probe(&Display)`.

Implementation notes:

- Wrap `Display`'s inner state (`handle`, `drm_file`, `Drop` calling
  `vaTerminate`) in an internal `Arc<Inner>` so `Display` derives `Clone`.
  Update all 8 public API sites (`Display::open_drm_display`, `Display::open`,
  `Display::create_surfaces`, `Surface::display`, `vpp::Processor::with_display`,
  `vpp::Processor::display`, `DmaBuf::import`, `encode::probe`) so callers
  pass `&Display` or `Display` without naming `Arc`; add an internal
  `ptr_eq` helper where `vpp.rs` compared `Arc::ptr_eq`.
- `Decoder::flush_exported` calls infallible `self.reset()` then
  `self.take_exported()`, so it can return `Result<Vec<ExportedFrame>,
  ExportError>` directly (or share `DecodeExportedError` if callers prefer one
  type; check ergonomics with `moq-video`).
- In `take_exported` (`kodecs-vaapi/src/decode.rs`), export every picture in
  `self.ready` into a new `Vec<ExportedFrame>` and clear `self.ready` only
  after the whole batch succeeds, so an export failure on any picture leaves
  the entire batch queued for CPU fallback without losing earlier frames. Add a
  unit test for error separation and multi-frame batch preservation.
- Rewrite the `encode::Config` docs that currently promise defaults removed
  with `Config::new` (`kodecs-vaapi/src/encode.rs`: struct doc citing
  `Config::new`, `qp`, `device`, and `color`), and update
  `kodecs-vaapi/MIGRATE.md` to show a full struct literal using
  `DEFAULT_MIN_QP..=MAX_QP` and `Color::infer(height)`.
- Run `just vaapi` on Linux hardware (Intel/AMD render node) in addition to
  `just ci`.

## Hosts

- linux - `kodecs-vaapi` is Linux-only and tests require an Intel or AMD render node (`just vaapi`)

## Closes

- [#109](https://github.com/moq-dev/kodecs/issues/109)
- [#129](https://github.com/moq-dev/kodecs/issues/129)
- [#146](https://github.com/moq-dev/kodecs/issues/146)
