# [XS] crates.io trusts kodecs's release workflow for kodecs-mpegts

## Goal

`kodecs-mpegts` 0.1.0 is published on crates.io with a trusted publisher for
`moq-dev/kodecs`, workflow `release.yml`, and environment `publish`, and its
`release = false` entry in `.release-plz.toml` is removed so automatic releases
publish future versions via OIDC rather than `CARGO_REGISTRY_TOKEN`.

## Plan

`kodecs-mpegts` lands with a `[[package]]` entry setting `release = false` in
`.release-plz.toml` because crates.io Trusted Publishing cannot create a new
crate. Note that `cargo publish -p kodecs-mpegts` verifies against published
`kodecs-h264` and `kodecs-h265` on crates.io, so if `main` carries unreleased
API changes in either crate that `kodecs-mpegts` uses, land and publish their
release PR first. After the maintainer publishes `0.1.0` and configures the
trusted publisher, delete that `.release-plz.toml` entry and update `README.md`'s
`kodecs-mpegts` row to link crates.io. Once `cargo info kodecs-mpegts` resolves
`0.1.0`, `moq-dev/moq`'s adoption quest unblocks.

## Waiting

- Maintainer (action): after the quests below land (and any release PR publishing
  `kodecs-h264`/`kodecs-h265` API changes it depends on has published), check
  `quest advisories` here and in moq-dev/moq for drafts touching the crate, publish
  `kodecs-mpegts 0.1.0` from the landed tree with a short-lived token, add its
  crates.io trusted publisher (repository `moq-dev/kodecs`, workflow
  `release.yml`, environment `publish`), and verify `cargo info kodecs-mpegts`
  resolves `0.1.0` and the trusted publisher appears on the crate's Settings
  page. Then remove the `release = false` entry from `.release-plz.toml`.

## Required

- [Port MoQ's fixes](/quest/m1/kodecs-mpegts/port-fixes.md) - moq-dev/moq cannot adopt a release without them
- [Trim the public API](/quest/m1/kodecs-mpegts/api.md) - removals after 0.1.0 are breaking
- [Fuzz the crate](/quest/m1/kodecs-mpegts/fuzz.md) - it parses untrusted input

## Closes

- [#218](https://github.com/moq-dev/kodecs/issues/218)
