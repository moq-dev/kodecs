# [XS] kodecs-v4l has every libv4l-rs fix it needs

## Goal

kodecs-v4l carries every fix
[raymanfx/libv4l-rs](https://github.com/raymanfx/libv4l-rs) has landed since
the last check, each ported with its test or recorded as not applying, and
`kodecs-v4l/README.md`'s `Upstream` section names the newest upstream commit
checked.

## Plan

Moved from moq-dev/moq's vendor sync with the crate, which recurs once per
MoQ release cycle; recreate this quest after each run.

Each run: compare upstream's default branch, plus its security advisories,
against the last checked commit. Port an XS security or correctness fix with
its regression test in this quest's PR, or record why it does not apply. Plan
anything larger, and any upstream feature worth having, with `/quest-plan`.
Skip dependency bumps.

Last checked (2026-10-31): upstream `master` through
[`30f6dbae`](https://github.com/raymanfx/libv4l-rs/commit/30f6dbaeed5cdb1b33760fc5b35c1b545cfe0e46)
(2024-10-05), with every commit since the `v4l-0.14.0` fork point dispositioned
in the README and no published advisories. Upstream has been dormant since.

Learned: the last run removed the unused `control` module and control APIs
instead of porting three fixes to them, so a fix to controls, the libv4l
backend, sys build scripts, examples, or FreeBSD has nothing to apply to.
Deleting an API with no consumer beats porting a fix to it.

## Waiting

- moq-dev/moq: the 0.22.0 release cut ships, starting the next release cycle; check that `hang`, which carries moq's shared minor, is 0.22.x on `release` (`gh api 'repos/moq-dev/moq/contents/rs/hang/Cargo.toml?ref=release' --jq .content | base64 -d | grep -m1 '^version'`; 0.21.25 on 2026-11-30)
