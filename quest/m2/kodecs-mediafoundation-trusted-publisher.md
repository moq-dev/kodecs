# [XS] Publish kodecs-mediafoundation 0.1.0 and configure crates.io Trusted Publisher

## Goal

Publish `kodecs-mediafoundation 0.1.0` on crates.io with git tag
`kodecs-mediafoundation-v0.1.0` and a crates.io Trusted Publisher for
`moq-dev/kodecs` (workflow `release.yml`, environment `publish`) once the
uninitialized-buffer UB fix (`mediafoundation-uninit-ub`) lands and passes Windows multi-GPU hardware tests (`#974`), then
remove its `release = false` entry from `.release-plz.toml:31-33` (and from
root `snek.toml` `[release]` if
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
or
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
has landed) and link crates.io in `README.md` and `site/public/index.html`.

Non-goals: adding MediaFoundation capture or AV1 encode/decode; bundling other
unpublished crates.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Track `kodecs-mediafoundation 0.1.0` publish in `m2`, gated on landing
  the `mediafoundation-uninit-ub` soundness fix first (rejected:
  publishing before the `Lock::write` uninit-slice UB fix lands; leaving
  `kodecs-mediafoundation` stuck at `release = false` indefinitely).

`kodecs-mediafoundation` is not a Rattle crate (no `snek.toml`), depends only
on published crates (`kodecs-h264 = "0.10.0"`, `kodecs-h265 = "0.7.0"`,
`thiserror = "2"`, `windows = "0.62"`, `windows-core = "0.62"`), and is already
listed in `llms.txt:44`.

1. **Confirm soundness fix and Windows multi-GPU tests pass**: Verify the
   `mediafoundation-uninit-ub` fix has landed on `main` and
   Windows hardware tests pass across installed GPUs.
2. **Dry-run and publish `0.1.0`**: Maintainer runs
   `cargo publish --dry-run --locked -p kodecs-mediafoundation` and
   `cargo publish --locked -p kodecs-mediafoundation` from the landed tree with
   a short-lived crates.io token (using `python just/rattle.py release cargo publish --locked -p kodecs-mediafoundation`
   if [kodecs-mediafoundation-core](/quest/m2/hw-portable-cores/kodecs-mediafoundation-core.md)
   has already added `kodecs-mediafoundation/snek.toml`).
3. **Tag and configure Trusted Publisher**: Maintainer pushes git tag
   `kodecs-mediafoundation-v0.1.0` on that exact commit and registers the
   crates.io Trusted Publisher (`moq-dev/kodecs`, workflow `release.yml`,
   environment `publish`).
4. **Remove `release = false` and update links (only after steps 1–3)**:
   Once `cargo info kodecs-mediafoundation` resolves `0.1.0`, land one PR that:
   - Deletes the `kodecs-mediafoundation` `release = false` entry from
     `.release-plz.toml:31-33` (and from root `snek.toml` `[release]` if
     `snek-release-plan-shadow.md` or `replace-release-plz-with-snek-release.md`
     has landed).
   - Adds `[↗](https://crates.io/crates/kodecs-mediafoundation "crates.io")` to
     `README.md:119` and updates `site/public/index.html:134` to link
     `https://crates.io/crates/kodecs-mediafoundation` with
     `<button class="add" type="button" data-copy="cargo add kodecs-mediafoundation">Copy cargo add</button>`.
   - Runs `just semver kodecs-mediafoundation`,
     `nix develop .#demo --command just site-test`, and
     `nix develop --command just ci`, and deletes this quest.

## Required

- [mediafoundation-uninit-ub](/quest/m1/mediafoundation-uninit-ub.md) - fixes the `Lock::write` uninitialized-slice UB before `0.1.0` ships it

## Waiting

- Maintainer (action): after the `mediafoundation-uninit-ub` fix
  lands on `main` and passes Windows multi-GPU tests, publish
  `kodecs-mediafoundation 0.1.0` (`cargo publish --locked -p kodecs-mediafoundation`),
  push git tag `kodecs-mediafoundation-v0.1.0`, and configure the crates.io
  Trusted Publisher (`moq-dev/kodecs`, `release.yml`, `publish`); verify via
  `cargo info kodecs-mediafoundation` resolving `0.1.0` and
  `git ls-remote --tags origin kodecs-mediafoundation-v0.1.0`.

## Hosts

- windows - verify Windows Media Foundation multi-GPU tests before publishing.
- linux - run `just semver kodecs-mediafoundation`, `just site-test`, and `just ci` after removing `release = false`.

## Related

- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - aligns unpublished hardware crate APIs while they can still break; land it first where possible
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - if it lands first, remove `release = false` from root `snek.toml` instead of `.release-plz.toml`
