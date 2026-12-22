# [L] Audit the code

## Goal

Audit the codebase for dead code, lint opt-outs, and unnecessary complexity, plan follow-up cleanups, and update the baseline for the next run.

## Plan

The [2026-12-20 audit](https://github.com/moq-dev/kodecs/pull/398) checked
[all 14 workspace members](https://github.com/moq-dev/kodecs/commit/27410bbf213e5e8dac4d4484f3ee2411792581e2).

- In a scratch tree, remove Rust `allow` and `expect` attributes, including
  those inside macros and `cfg_attr`. Exclude Verus's `verifier::allow`.
  Counted 209 `expect` attributes, down from 212, and nine `allow` attributes.
  Seven cover bindings, one covers ALSA's enum conversion and one guards
  VA-API's Linux-only doc links on other targets. Leave bindgen output out
  of cleanup.
- Run workspace Clippy on all targets and features in `.#reference-build`
  with `--cap-lints warn -W unreachable-pub -W unnameable-types`. Use those
  flags in `RUSTDOCFLAGS` for `cargo doc --workspace --no-deps --all-features`.
  Set `RUSTFLAGS="--cap-lints warn"` too, since rustdoc builds dependencies
  with rustc and removing the Opus AVX2 exception exposes `deny(unsafe_code)`.
- Recheck the three handwritten Linux `dead_code` warnings against their
  users. ALSA's macro generates `AudioTstampType::from_c_int` although only
  four of five enums need the reverse conversion. SRT listener tests match
  the reason in `NotHandled`. VA-API keeps the DRM file open until the last
  display owner calls `vaTerminate`.
- Trace public items through re-exports, `#[from]` conversions, features and
  [MoQ callers](https://github.com/moq-dev/moq/tree/1d829b0c98cf7caaad05355f006fa03daab9ae35/rs).
  MoQ used eight crates directly, matched Opus and VA-API errors and called
  SRT's `as_elapsed`. Check open adoption PRs too, including the
  [H.264 encoder and decoder](https://github.com/moq-dev/moq/pull/12637).
  Check H.264's re-exported syntax separately from its optional codecs.
- Keep the safe Opus port's libopus 1.6.1 operation order for bit-exactness.
  Check that only feature detection selects AVX2. Keep NVENC's `ResourceApi`
  and `CompletionDriver` test seams and the `same_session` check that rejects
  foreign buffers before they reach the driver. RTMP deliberately skips
  packet 2 verification for Flash compatibility.
- MPEG-TS still had 89 lint exceptions, 24 in `schedule.rs`.
  This audit removed two by passing the borrowed unit to the SI and table
  checks. Unpadded admission also dropped its unused packet budget.
  Recheck that each lane's weight matches its queue length and that completion indices
  still refer to the same packets after reordering as the
  [MPEG-TS consolidation](/quest/m2/kodecs-mpegts/consolidate.md) unifies
  padded and unpadded scheduling.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate, which holds this audit behind multi-month decoder work).

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

### Test coverage

Fetch the inputs with `just fetch` and measure once on Linux in `.#reference`
so the reference tests can load OpenH264. Use a scratch `CARGO_TARGET_DIR`,
nixpkgs' cargo-llvm-cov and `LLVM_COV` and `LLVM_PROFDATA` matching
`rustc -vV` (0.9.2 and LLVM 22.1.8 this run). Commit no tooling.

```sh
cargo llvm-cov --workspace --all-targets --all-features --locked --lcov --no-default-ignore-filename-regex --output-path coverage.lcov
```

On the December 20 base, 1,037 tests passed and 63 were ignored (GPU, vivid,
RTMP and SRT interop). Disable the default file filter to include tests,
benches and examples. Keep only workspace member paths, including generated
bindings, and strip prefixes before the crate directory. Count each LCOV
`DA` line once per path and line number, covered if any count is positive.
Previous runs reported some files under multiple paths.
VA-API's generated `libva.rs` alone had 5,175 uncovered lines.

| Crate | Lines covered / total | Coverage |
| --- | ---: | ---: |
| kodecs-alsa | 1,101 / 2,069 | 53.2% |
| kodecs-h264 | 10,127 / 10,455 | 96.9% |
| kodecs-h264-harness | 1,469 / 1,596 | 92.0% |
| kodecs-h264-reference | 1,366 / 1,680 | 81.3% |
| kodecs-h265 | 2,335 / 2,647 | 88.2% |
| kodecs-mpegts | 7,955 / 8,939 | 89.0% |
| kodecs-nvenc | 4,316 / 8,176 | 52.8% |
| kodecs-opus | 14,199 / 14,638 | 97.0% |
| kodecs-opus-harness | 1,962 / 2,328 | 84.3% |
| kodecs-pipewire | 4,062 / 5,159 | 78.7% |
| kodecs-rtmp | 8,204 / 9,033 | 90.8% |
| kodecs-srt | 12,041 / 13,525 | 89.0% |
| kodecs-v4l | 335 / 872 | 38.4% |
| kodecs-vaapi | 6,097 / 14,783 | 41.2% |
| Workspace | 75,569 / 95,900 | 78.8% |

Recheck the [invariants audit](/quest/m2/audit-invariants.md) for the Opus
oracles, H.264 conformance and differential fuzzing, and the hardware suites.
All four [Nightly vivid tests](https://github.com/moq-dev/kodecs/actions/runs/50580937561/job/156073753417)
passed on identical V4L2 sources. [Miri](https://github.com/moq-dev/kodecs/actions/runs/50580937561/job/156073753353)
covered ALSA, PipeWire, VA-API and NVENC. No GPU job ran the ignored NVENC
or VA-API tests. The [benchmark job](https://github.com/moq-dev/kodecs/actions/runs/50580937561/job/156073753166)
was cancelled. Check [the existing benchmark work](https://github.com/moq-dev/kodecs/pull/177)
before filing a follow-up.

## Role

- advice

## Scheduled

- 2027-01-20 - one month after the last run
