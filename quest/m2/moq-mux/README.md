# Extract pure codec parsers and containers from moq-mux

## Goal

Extract pure, sans-IO codec bitstream and caption parsers and container
demuxers/muxers from `moq-dev/moq`'s `moq-mux` into `kodecs` without MoQ or
`hang` types, so container crates, `moq`, and external Rust callers share one
tested implementation.

## Plan

Building on [moq-dev/moq#13793](https://github.com/moq-dev/moq/issues/13793) and
the earlier `kodecs-mpegts` and `kodecs-rtmp` extractions, each extraction lands
through an evaluation-before-publish gate so `kodecs` never strands orphaned
crates on crates.io:

1. **Draft PR + local `moq` evaluation**: keep the `kodecs` implementation PR in
   draft (never merge ahead of the verdict, since `.github/workflows/release.yml`
   runs `release-plz release` on every push to `main`). After `just ci` passes
   here, test the downstream `moq-dev/moq` adoption locally via an uncommitted
   `[patch.crates-io]` override (per `AGENTS.md`), report the real `moq`
   before/after diff (net LoC delta, dropped dependencies, call-site
   simplification, and test parity) in the draft PR, and pause under PR
   `## Waiting` for a `Maintainer:` keep/revise/drop verdict (never auto-merge).
2. **Merge and publish on keep**: on a drop verdict, close the draft PR with
   nothing reaching `main` or crates.io. On a keep verdict, merge to `main`; for
   brand-new crate names not yet on crates.io, a `Maintainer (action):` step
   handles the one-time initial crates.io / Trusted Publishing setup, after
   which `.github/workflows/release.yml` publishes `0.1.0` for `moq-dev/moq` to
   depend on.

Downstream alignment: [moq-dev/moq#13816](https://github.com/moq-dev/moq/issues/13816)
tracks updating `moq-dev/moq`'s `quest/0.24/kodecs-{parsers,flv,mkv}.md`
`## Waiting` items from requiring crates.io publication to allowing
`[patch.crates-io]` evaluation first; `kodecs` work does not block on it because
each `kodecs` draft PR runs the local `[patch.crates-io]` evaluation directly.
