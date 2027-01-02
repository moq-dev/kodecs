# [XS] Publish kodecs-vkvideo 0.1.0 and configure crates.io Trusted Publisher

## Goal

Publish `kodecs-vkvideo 0.1.0` on crates.io with git tag
`kodecs-vkvideo-v0.1.0` and a crates.io Trusted Publisher for `moq-dev/kodecs`
(workflow `release.yml`, environment `publish`) once the alignment and
non-AMD H.265 transform-depth gate (`vkvideo-alignment-and-h265-gate`)
lands and `just vkvideo` passes, then remove its
`release = false` entry from `.release-plz.toml` (and from root
`snek.toml` `[release]` if
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
or
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
has landed) and link crates.io in `README.md` and `site/public/index.html`.

Non-goals: blocking `0.1.0` on Vulkan Video decoding (tracked separately in
[vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md)); or
bundling other unpublished crates.

## Plan

Decided 2027-01-01 (maintainer, `/quest-run`):

- ✅ The agent running this quest publishes `kodecs-vkvideo 0.1.0`, pushes the
  tag and adds the Trusted Publisher itself, once every `## Required` quest and
  the hardware API alignment
  ([#1010](https://github.com/moq-dev/kodecs/pull/1010)) have landed, and
  `just vkvideo` and the dry run pass.
  It asks the maintainer only for sign-ins (rejected: the maintainer running
  each publish by hand).

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Track `kodecs-vkvideo 0.1.0` publish in `m2`, gated on the
  `vkvideo-alignment-and-h265-gate` fix rather than blocking `0.1.0` on decode
  (rejected: holding `0.1.0` until Vulkan Video decode lands; leaving
  `kodecs-vkvideo` with no publish path).

`kodecs-vkvideo` is not a Rattle crate (no `snek.toml`), depends only on
published crates (`ash = "0.38"`, `bytes = "1"`, `kodecs-h264 = "0.10.0"`,
`kodecs-h265 = "0.7.0"`, `thiserror = "2"`, `tracing = "0.1"`), and is already
listed in `llms.txt` and `quest.toml` (`miri-vkvideo`).

1. **Confirm safety/vendor gate and `just vkvideo` pass**: Verify
   `vkvideo-alignment-and-h265-gate` has landed on `main` and
   `just vkvideo` passes with Vulkan validation enabled.
2. **Dry-run and publish `0.1.0`**: Run
   `cargo publish --dry-run --locked -p kodecs-vkvideo` and
   `cargo publish --locked -p kodecs-vkvideo` from the landed tree with a
   short-lived crates.io token (using `python just/rattle.py release cargo publish --locked -p kodecs-vkvideo`
   if [kodecs-vkvideo-core](/quest/m2/hw-portable-cores/kodecs-vkvideo-core.md)
   has already added `kodecs-vkvideo/snek.toml`).
3. **Tag and configure Trusted Publisher**: Push git tag
   `kodecs-vkvideo-v0.1.0` on that exact commit and add the crates.io
   Trusted Publisher (`moq-dev/kodecs`, workflow `release.yml`, environment
   `publish`).
4. **Remove `release = false` and update links (only after steps 1–3)**:
   Once `cargo info kodecs-vkvideo` resolves `0.1.0`, land one PR that:
   - Deletes the `kodecs-vkvideo` `release = false` entry from
     `.release-plz.toml` (and from root `snek.toml` `[release]` if
     `snek-release-plan-shadow.md` or `replace-release-plz-with-snek-release.md`
     has landed).
   - Adds `[↗](https://crates.io/crates/kodecs-vkvideo "crates.io")` to
     its row in `README.md` and updates its row in `site/public/index.html` to link
     `https://crates.io/crates/kodecs-vkvideo` with
     `<button class="add" type="button" data-copy="cargo add kodecs-vkvideo">Copy cargo add</button>`.
   - Runs `just semver kodecs-vkvideo`,
     `nix develop .#demo --command just site-test`, and
     `nix develop --command just ci`, and deletes this quest.

## Required

- [vkvideo-alignment-and-h265-gate](/quest/m1/vkvideo-alignment-and-h265-gate.md) - bounds driver-aligned bitstream sizes and gates H.265 transform depths on non-AMD vendors before `0.1.0`

## Hosts

- linux - run `just vkvideo`, `just semver kodecs-vkvideo`, `just site-test`, and `just ci`.

## Related

- [vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md) - future Vulkan Video decode expansion
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - if it lands first, remove `release = false` from root `snek.toml` instead of `.release-plz.toml`
