# [S] Move to the next swole release

## Goal

The flake's `swole` CLI and the five benchmark crates (`kodecs-h264-harness`,
`kodecs-h264-reference`, `kodecs-opus`, `kodecs-opus-harness`, and `kodecs-rtmp`)
use the first `swole` release after 0.2.0. The crates declare a plain caret
requirement instead of `=0.2.0`, and Nightly reads the new report format.

## Plan

Imported from [#258](https://github.com/moq-dev/kodecs/issues/258) and
[#365](https://github.com/moq-dev/kodecs/issues/365). The release unblocks three
things merged in `swole` since 0.2.0 on 2026-12-12: cached test replay for
[the staged vectors](/quest/m1/stage-conformance-vectors.md), honest verdicts for
[the benchmark gate](/quest/m2/bench-gate.md), and versioned wire protocol, which
makes the exact pins unnecessary.

- Update `flake.nix`'s `swole` input to the release and bump `flake.lock`.
- Change `swole = "=0.2.0"` to a caret requirement in the five manifests, update
  `Cargo.lock`, and rewrite the comments there and in `flake.nix` that explain exact
  lockstep.
- In `.github/workflows/nightly.yml`, accept report `schema_version` 4 and its
  `unresolved` verdict, with `change.reason` and per-row `windows`. If
  [#177](https://github.com/moq-dev/kodecs/pull/177) has landed, its shard and report
  jobs need the same change.
- Keep skipping the paired comparison when the baseline speaks another protocol, and
  say so in its comment. The first `swole sim main` after the bump cannot compare
  either, because the base still speaks protocol 1.
- Run `just ci`, then `just bench` and `swole list` against the new CLI. Compare warm
  `just test` time before and after, since 0.2.0 stopped its sandboxed pass from
  replaying across runs.

## Waiting

- kixel-ai/swole: [publish `swole` and `cargo-swole` after 0.2.0](https://github.com/kixel-ai/swole/issues/414). Check that `gh api repos/kixel-ai/swole/releases --jq '.[0].tag_name'` is newer than `cargo-swole-v0.2.0` and that crates.io has the matching `swole`.

## Closes

- [#258](https://github.com/moq-dev/kodecs/issues/258)
- [#365](https://github.com/moq-dev/kodecs/issues/365)

## Related

- [Finish the paired benchmarks every night](/quest/m1/bench-nightly.md) - edits the same Nightly job
- [Audit dependencies](/quest/m2/audit-deps.md) - tracks `swole` releases
