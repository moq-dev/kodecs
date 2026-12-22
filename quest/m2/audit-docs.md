# [M] Audit the docs

## Goal

Audit repository documentation, crate lists, and downstream adoption claims against the code, plan follow-up fixes, and update the baseline for the next run.

## Plan

The [2026-12-20 audit](https://github.com/moq-dev/kodecs/pull/397) checked
[27410bbf](https://github.com/moq-dev/kodecs/commit/27410bbf213e5e8dac4d4484f3ee2411792581e2).

- Nine libraries were on crates.io. MPEG-TS and PipeWire awaited first publication.
  Both H.264 test crates and the Opus harness set `publish = false`.
- [MoQ's workspace](https://github.com/moq-dev/moq/blob/1d829b0c98cf7caaad05355f006fa03daab9ae35/Cargo.toml)
  used eight directly. Audio used Opus, video used H.264, H.265, NVENC, V4L2
  and VA-API, the muxer used both video parsers, and the bridges used RTMP and SRT.
- The 824 missing docs on handwritten APIs from the previous audit are now
  covered in [ALSA](https://github.com/moq-dev/kodecs/pull/296),
  [PipeWire](https://github.com/moq-dev/kodecs/pull/297) and
  [SRT](https://github.com/moq-dev/kodecs/pull/299). On Linux, the only remaining
  `missing_docs` warnings came from 29 hand-transcribed NVENC version constants
  in `sys/version.rs` and 6,766 bindgen items (NVENC 2,503, PipeWire 1,365,
  V4L2 2,886, VA-API 12).

Check the root crate list against the workspace manifest and crates.io API.
Verify downstream adoption claims against the downstream manifests or published
dependency metadata. Check HTTP links with GET (`Accept: text/html` for crates.io
pages) and verify fragments where a guide has moved. Check the rendered rustdoc
field links too. For a missing first-release tag, the published crate records
the source commit in `.cargo_vcs_info.json`.

Use the existing `just check` and `just test` for rustdoc and doctests. Inventory
all members on Linux in the `.#reference-build` shell after fetching build inputs.

```sh
RUSTDOCFLAGS="--force-warn missing_docs" cargo doc --workspace --no-deps --all-features --locked --message-format=json
```

Group `missing_docs` diagnostics by target and primary source file. Count
macro expansions in handwritten wrappers with the wrapper, and only the
generated files themselves as bindgen output.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Scheduled

- 2027-01-20 - one month after the last run
