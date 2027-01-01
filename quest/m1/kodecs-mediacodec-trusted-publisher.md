# [XS] Publish kodecs-mediacodec 0.1.0 and configure crates.io Trusted Publisher

## Goal

Publish `kodecs-mediacodec 0.1.0` on crates.io with git tag
`kodecs-mediacodec-v0.1.0` and a crates.io Trusted Publisher for
`moq-dev/kodecs` (workflow `release.yml`, environment `publish`), then delete
its `release = false` entry from `.release-plz.toml` (or root `snek.toml` if
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
has landed) and add its crates.io link to `README.md` and
`site/public/index.html`.

Non-goals: blocking `0.1.0` on [#956](https://github.com/moq-dev/kodecs/issues/956)
(the Android 10–11 API 29–30 Codec2 missing `stride`/`slice-height` caveat is
already fail-closed with `Error::Codec` and documented in
`kodecs-mediacodec/src/lib.rs:8-11`, `kodecs-mediacodec/README.md:3-4,31-36`,
and `llms.txt:43`); or bundling other unpublished crates
(`kodecs-mediafoundation`, `kodecs-videotoolbox`, `kodecs-vkvideo`,
`kodecs-webrtc`).

## Plan

Decided 2027-01-01 (maintainer, `/quest-run`):

- ✅ The agent running this quest publishes `kodecs-mediacodec 0.1.0`, pushes
  the tag and adds the Trusted Publisher itself, once every `## Required` quest
  and the hardware encoder API alignment
  ([#1010](https://github.com/moq-dev/kodecs/pull/1010)) have landed, and the
  Pixel 8a device tests and the dry run pass. It asks the maintainer only for
  sign-ins and for the phone (rejected: the maintainer running each publish by
  hand).

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#954](https://github.com/moq-dev/kodecs/issues/954)):

- ✅ Track manual crates.io `0.1.0` publish, tag `kodecs-mediacodec-v0.1.0`,
  Trusted Publisher setup, and `release = false` cleanup under
  `Maintainer (action)` without blocking on `#956` (rejected: inline fix before
  publish; blocking `0.1.0` on `#956`; bundling other unpublished crates).

`kodecs-mediacodec` was verified on a Pixel 8a (`#955`, commit `18ee066c`)
before `#960` replaced `ndk` with its own layer over `ndk-sys`, which has only
run on an Android 15 emulator, so run the ignored device tests on the Pixel 8a
again before publishing (`kodecs-mediacodec/README.md`, "Verified devices"). It is
not a Rattle crate (no `snek.toml`, excluded from `rattle-package` in
`quest.toml`), depends only on published crates (`bytes = "1"`,
`kodecs-h264 = "0.9.0"`, `kodecs-h265 = "0.6.0"`, `ndk-sys = "0.6"`), packages cleanly (`cargo package --list --locked -p kodecs-mediacodec`),
and is already listed in `llms.txt:43` and `just/invariants.py:28`.

1. **Dry-run and publish `0.1.0`**: Run
   `cargo publish --dry-run --locked -p kodecs-mediacodec` and then publish
   `kodecs-mediacodec 0.1.0` from the landed tree with a short-lived crates.io
   token (`cargo publish --locked -p kodecs-mediacodec`, or
   `python just/rattle.py release cargo publish --locked -p kodecs-mediacodec`
   if [kodecs-mediacodec-core](/quest/m2/hw-portable-cores/kodecs-mediacodec-core.md)
   has already added `kodecs-mediacodec/snek.toml`).
2. **Tag the published commit**: Create and push git tag
   `kodecs-mediacodec-v0.1.0` on that exact commit (required so `just semver`
   has a tag baseline and `just release` includes the crate).
3. **Configure crates.io Trusted Publisher**: Add the crates.io
   Trusted Publisher for `kodecs-mediacodec` (repository `moq-dev/kodecs`,
   workflow `release.yml`, environment `publish`).
4. **Remove `release = false` and link crates.io (only after steps 1–3)**:
   Do not run this step before steps 1–3 complete and `cargo info kodecs-mediacodec`
   resolves `0.1.0`, because `just semver` fails on unpublished crates without
   `release = false`. Once verified, land one PR that:
   - Removes the `kodecs-mediacodec` `release = false` entry from
     `.release-plz.toml:27-29` (or the root `snek.toml` equivalent if
     [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
     has already landed).
   - Adds `[↗](https://crates.io/crates/kodecs-mediacodec "crates.io")` to the
     `kodecs-mediacodec` row at `README.md:118`, and updates the matching row
     at `site/public/index.html:133` to link
     `https://crates.io/crates/kodecs-mediacodec` with the
     `<button class="add" type="button" data-copy="cargo add kodecs-mediacodec">Copy cargo add</button>`
     action (required by `site/check.py:51-64`).
   - Runs `just semver kodecs-mediacodec`, `nix develop .#demo --command just site-test`,
     and `nix develop --command just ci`, and deletes this quest.

## Required

- [mediacodec-post-960-fixes](/quest/m1/mediacodec-post-960-fixes.md) - fixes `EncoderState::with_parameter_sets` duplication, 32-bit `isize::MAX` FFI checks, and `on_image` null guard before Pixel 8a re-verification and `0.1.0` publish

## Waiting

- Maintainer (action): connect the Pixel 8a to `fedora` over USB with debugging
  allowed, once [mediacodec-post-960-fixes](/quest/m1/mediacodec-post-960-fixes.md)
  has landed, so the ignored device tests can run again; verify via
  `adb devices` on `fedora` listing it as `device`.

## Hosts

- linux - run `just semver kodecs-mediacodec`, `nix develop .#demo --command just site-test`, and `nix develop --command just ci` after removing `release = false`.

## Closes

- [#954](https://github.com/moq-dev/kodecs/issues/954)

## Related

- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - if it lands first, remove `kodecs-mediacodec`'s `release = false` from root `snek.toml` instead of `.release-plz.toml`
- [#956](https://github.com/moq-dev/kodecs/issues/956) - Android 10–11 Codec2 caveat (already fail-closed and documented; non-blocking for `0.1.0`)
