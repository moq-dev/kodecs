# [XS] Verify Apple Silicon hardware and publish kodecs-videotoolbox 0.1.0

## Goal

Re-run the Apple Silicon hardware round-trip suite (`just videotoolbox --include-ignored`)
after `#966` (`9c990709`), publish `kodecs-videotoolbox 0.1.0` on crates.io
with git tag `kodecs-videotoolbox-v0.1.0` and a crates.io Trusted Publisher for
`moq-dev/kodecs` (workflow `release.yml`, environment `publish`), then remove
its `release = false` entry from `.release-plz.toml:35-37` (and from root
`snek.toml` `[release]` if
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
or
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
has landed) and link crates.io in `README.md` and `site/public/index.html`.

Non-goals: expanding VideoToolbox codec scope beyond H.264/H.265 or bundling
other unpublished crates.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Track `kodecs-videotoolbox 0.1.0` publish in `m2` after Apple Silicon
  hardware verification of `#966`'s callback-safety and frame-drop fixes
  (rejected: leaving `kodecs-videotoolbox` stuck at `release = false` with no
  publish path).

`kodecs-videotoolbox` is not a Rattle crate (no `snek.toml`), depends only on
published crates (`kodecs-h264 = "0.10.0"`, `kodecs-h265 = "0.7.0"`,
`thiserror = "2"`, Apple `objc2-*` crates), and is already listed in
`llms.txt:45` and `quest.toml` (`miri-videotoolbox`).

1. **Verify Apple Silicon hardware round trips**: Run
   `nix develop --command just videotoolbox --include-ignored` on an Apple
   Silicon Mac to confirm `#966` passes live VideoToolbox H.264/H.265 encode
   and decode tests.
2. **Dry-run and publish `0.1.0`**: Maintainer runs
   `cargo publish --dry-run --locked -p kodecs-videotoolbox` and then
   `cargo publish --locked -p kodecs-videotoolbox` from the landed tree with a
   short-lived crates.io token (using `python just/rattle.py release cargo publish --locked -p kodecs-videotoolbox`
   if [kodecs-videotoolbox-core](/quest/m2/hw-portable-cores/kodecs-videotoolbox-core.md)
   has already added `kodecs-videotoolbox/snek.toml`).
3. **Tag and configure Trusted Publisher**: Maintainer pushes git tag
   `kodecs-videotoolbox-v0.1.0` on that exact commit and registers the
   crates.io Trusted Publisher (`moq-dev/kodecs`, workflow `release.yml`,
   environment `publish`).
4. **Remove `release = false` and update links (only after steps 1–3)**:
   Once `cargo info kodecs-videotoolbox` resolves `0.1.0`, land one PR that:
   - Deletes the `kodecs-videotoolbox` `release = false` entry from
     `.release-plz.toml:35-37` (and from root `snek.toml` `[release]` if
     `snek-release-plan-shadow.md` or `replace-release-plz-with-snek-release.md`
     has landed).
   - Adds `[↗](https://crates.io/crates/kodecs-videotoolbox "crates.io")` to
     `README.md:120` and updates `site/public/index.html:135` to link
     `https://crates.io/crates/kodecs-videotoolbox` with
     `<button class="add" type="button" data-copy="cargo add kodecs-videotoolbox">Copy cargo add</button>`.
   - Runs `just semver kodecs-videotoolbox`,
     `nix develop .#demo --command just site-test`, and
     `nix develop --command just ci`, and deletes this quest.

## Waiting

- Maintainer (action): run `just videotoolbox --include-ignored` on Apple
  Silicon hardware, publish `kodecs-videotoolbox 0.1.0` from the landed tree
  (`cargo publish --locked -p kodecs-videotoolbox`), push git tag
  `kodecs-videotoolbox-v0.1.0`, and configure the crates.io Trusted Publisher
  (`moq-dev/kodecs`, `release.yml`, `publish`); verify via
  `cargo info kodecs-videotoolbox` resolving `0.1.0` and
  `git ls-remote --tags origin kodecs-videotoolbox-v0.1.0`.

## Hosts

- macos - run `just videotoolbox --include-ignored` on Apple Silicon hardware.
- linux - run `just semver kodecs-videotoolbox`, `just site-test`, and `just ci` after removing `release = false`.

## Related

- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - aligns unpublished hardware crate APIs while they can still break; land it first where possible
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - if it lands first, remove `release = false` from root `snek.toml` instead of `.release-plz.toml`
