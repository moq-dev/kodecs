# [XS] Relax swole's exact crate pins once swole ships wire protocol versioning

## Goal

All five benchmark crates (`kodecs-h264-harness`, `kodecs-h264-reference`,
`kodecs-opus`, `kodecs-opus-harness`, and `kodecs-rtmp`) declare a plain caret
`swole` dev-dependency on a release carrying wire protocol versioning
(`SWOLE_PROTOCOL`) instead of exact `=0.2.0` pins, matching `flake.nix`'s pinned
`swole` CLI and letting compatible releases pair without lockstep version bumps.

## Plan

Imported from [#258](https://github.com/moq-dev/kodecs/issues/258) (originally
filed against `=0.1.1` before [moq-dev/kodecs#316](https://github.com/moq-dev/kodecs/pull/316)
bumped the exact pins to `=0.2.0`).

- Update `flake.nix`'s `swole` input rev to the new release tag/commit carrying
  [kixel-ai/swole#342](https://github.com/kixel-ai/swole/pull/342) and bump
  `flake.lock`.
- Change `swole = "=0.2.0"` to a plain caret requirement (`swole = "<release>"`)
  in all five manifests (`kodecs-h264-harness/Cargo.toml`,
  `kodecs-h264-reference/Cargo.toml`, `kodecs-opus/Cargo.toml`,
  `kodecs-opus-harness/Cargo.toml`, and `kodecs-rtmp/Cargo.toml`), update
  `Cargo.lock`, and rewrite the comments in those five manifests and `flake.nix`
  that explain exact version lockstep (note `kodecs` has no Cargo Dependabot
  grouping to update).
- Check `.github/workflows/nightly.yml`'s baseline-skip step: keep skipping
  paired comparison when the baseline predates `SWOLE_PROTOCOL` (e.g. `0.2.0`),
  and update its comment to describe wire protocol compatibility rather than
  exact release lockstep (and confirm whether any schema/CLI change in the new
  `swole` release affects Nightly's report step).
- Run `nix develop --command just ci` and a smoke `just bench` / `swole list`
  check against the updated CLI and harness crates.

## Waiting

- kixel-ai/swole: publish a `swole` / `cargo-swole` release carrying
  [kixel-ai/swole#342](https://github.com/kixel-ai/swole/pull/342) (merged to
  `main` after `cargo-swole-v0.2.0`). Check that
  `gh api repos/kixel-ai/swole/releases --jq '.[0].tag_name'` is newer than
  `cargo-swole-v0.2.0` and that its commit includes `095b9e1`.

## Closes

- [#258](https://github.com/moq-dev/kodecs/issues/258)

## Related

- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - shares Nightly's `swole` benchmark job and explicitly leaves relaxing exact pins to this quest
- [Audit dependencies](/quest/m2/audit-deps.md) - tracks `swole` release drift
