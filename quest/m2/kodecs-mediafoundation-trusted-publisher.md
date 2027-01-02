# [XS] Publish kodecs-mediafoundation 0.1.0 and configure crates.io Trusted Publisher

## Goal

Publish `kodecs-mediafoundation 0.1.0` on crates.io with git tag
`kodecs-mediafoundation-v0.1.0` and a crates.io Trusted Publisher for
`moq-dev/kodecs` (workflow `release.yml`, environment `publish`) once the
uninitialized-buffer UB fix (`mediafoundation-uninit-ub`) lands and passes Windows multi-GPU hardware tests (`#974`), then
remove its `release = false` entry from `.release-plz.toml` (and from
root `snek.toml` `[release]` if
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
or
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
has landed) and link crates.io in `README.md` and `site/public/index.html`.

Non-goals: adding MediaFoundation capture or AV1 encode/decode; bundling other
unpublished crates.

## Plan

Decided 2027-01-01 (maintainer, `/quest-run`):

- ✅ The agent running this quest publishes `kodecs-mediafoundation 0.1.0`, pushes
  the tag and adds the Trusted Publisher itself, once the
  hardware API alignment
  ([#1010](https://github.com/moq-dev/kodecs/pull/1010)) has landed, and
  the ignored Windows GPU tests and the dry run pass on `windows`.
  It asks the maintainer only for sign-ins (rejected: the maintainer running
  each publish by hand).

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Track `kodecs-mediafoundation 0.1.0` publish in `m2`, gated on landing
  the `mediafoundation-uninit-ub` soundness fix first (rejected:
  publishing before the `Lock::write` uninit-slice UB fix lands; leaving
  `kodecs-mediafoundation` stuck at `release = false` indefinitely).

`kodecs-mediafoundation` is not a Rattle crate (no `snek.toml`), depends only
on published crates (`bytes = "1"`, `kodecs-h264 = "0.10.0"`, `kodecs-h265 = "0.7.0"`,
`thiserror = "2"`, `windows = "0.62"`, `windows-core = "0.62"`), and is already
listed in `llms.txt`.

1. **Confirm soundness fix and Windows multi-GPU tests pass**: Verify the
   `mediafoundation-uninit-ub` fix has landed on `main` and
   Windows hardware tests pass across installed GPUs.
2. **Dry-run and publish `0.1.0`**: Run
   `cargo publish --dry-run --locked -p kodecs-mediafoundation` and
   `cargo publish --locked -p kodecs-mediafoundation` from the landed tree with
   a short-lived crates.io token (using `python just/rattle.py release cargo publish --locked -p kodecs-mediafoundation`
   if [kodecs-mediafoundation-core](/quest/m2/hw-portable-cores/kodecs-mediafoundation-core.md)
   has already added `kodecs-mediafoundation/snek.toml`).
3. **Tag and configure Trusted Publisher**: Push git tag
   `kodecs-mediafoundation-v0.1.0` on that exact commit and add the
   crates.io Trusted Publisher (`moq-dev/kodecs`, workflow `release.yml`,
   environment `publish`).
4. **Remove `release = false` and update links (only after steps 1–3)**:
   Once `cargo info kodecs-mediafoundation` resolves `0.1.0`, land one PR that:
   - Deletes the `kodecs-mediafoundation` `release = false` entry from
     `.release-plz.toml` (and from root `snek.toml` `[release]` if
     `snek-release-plan-shadow.md` or `replace-release-plz-with-snek-release.md`
     has landed).
   - Adds `[↗](https://crates.io/crates/kodecs-mediafoundation "crates.io")` to
     its row in `README.md` and updates its row in `site/public/index.html` to link
     `https://crates.io/crates/kodecs-mediafoundation` with
     `<button class="add" type="button" data-copy="cargo add kodecs-mediafoundation">Copy cargo add</button>`.
   - Runs `just semver kodecs-mediafoundation`,
     `nix develop .#demo --command just site-test`, and
     `nix develop --command just ci`, and deletes this quest.

## Hosts

- windows - verify Windows Media Foundation multi-GPU tests before publishing.
- linux - run `just semver kodecs-mediafoundation`, `just site-test`, and `just ci` after removing `release = false`.

## Related

- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - if it lands first, remove `release = false` from root `snek.toml` instead of `.release-plz.toml`
