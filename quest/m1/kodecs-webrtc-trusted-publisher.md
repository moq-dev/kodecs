# [XS] Publish kodecs-webrtc 0.1.0 and configure crates.io Trusted Publisher

## Goal

Publish `kodecs-webrtc 0.1.0` on crates.io (with materialized `src/generated/`
Rattle sources so the crates.io archive builds offline with plain Cargo), push
git tag `kodecs-webrtc-v0.1.0`, register a crates.io Trusted Publisher for
`moq-dev/kodecs` (workflow `release.yml`, environment `publish`), then delete
its `release = false` line from `.release-plz.toml:39-42` (preserving
`semver_check_features = [["default"], ["session"]]`) and from root `snek.toml`
`[release]` if
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
or
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)
has landed, and link crates.io in `README.md` and `site/public/index.html`.

Non-goals: enabling `session` on `wasm32` (DTLS requires OS randomness);
bundling other unpublished crates; or changing `kodecs-webrtc`'s public API.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Add `kodecs-webrtc 0.1.0` publish to `m1`, gated on
  [adopt-fail-closed-mir-freshness](/quest/m1/adopt-fail-closed-mir-freshness.md)
  so `/proofs/**` ships in the published `0.1.0` archive alongside
  `mir/sources.sha256` (`kodecs-webrtc` is already proven in native Rattle with
  `specs/Allows.antt`, `klaw` models, fuzz targets, FFmpeg/`str0m` interop,
  `#967` hardening, and `#991` ICE secret zeroizing, and depends only on
  published crates) (rejected: leaving `kodecs-webrtc` stuck at
  `release = false` with no publish path; publishing `0.1.0` before `/proofs/**`
  is added to `kodecs-webrtc/Cargo.toml`).

`kodecs-webrtc` is a native Rattle crate (`kodecs-webrtc/snek.toml`), so its
manual `0.1.0` publish **must** run after
[adopt-fail-closed-mir-freshness](/quest/m1/adopt-fail-closed-mir-freshness.md)
(adding `/proofs/**` to `kodecs-webrtc/Cargo.toml`) and materialize
`src/generated/` via `just/rattle.py release` (never bare `cargo publish`
without materialized generated Rust, which would fail offline plain-Cargo
builds).

1. **Verify offline archive and dry-run materialized publish**:
   - Confirm `nix develop --command just rattle-package kodecs-webrtc` passes.
   - Maintainer runs
     `nix develop --command python3 just/rattle.py release cargo publish --dry-run --locked -p kodecs-webrtc`
     on a clean landed checkout.
2. **Publish `0.1.0` with materialized Rattle sources**:
   - Maintainer runs
     `nix develop --command python3 just/rattle.py release cargo publish --locked -p kodecs-webrtc`
     from the landed tree with a short-lived crates.io token (note
     `just/rattle.py release` appends `--allow-dirty` automatically while
     `src/generated/` is materialized and cleans it up on exit).
3. **Tag and configure Trusted Publisher**:
   - Maintainer creates and pushes git tag `kodecs-webrtc-v0.1.0` on that exact
     commit.
   - Maintainer adds the crates.io Trusted Publisher for `kodecs-webrtc`
     (repository `moq-dev/kodecs`, workflow `release.yml`, environment
     `publish`).
4. **Remove `release = false` and update links (only after steps 1–3)**:
   Once `cargo info kodecs-webrtc` resolves `0.1.0`, land one PR that:
   - Removes **only** `release = false` from `kodecs-webrtc`'s `[[package]]`
     block at `.release-plz.toml:39-42`, **keeping**
     `semver_check_features = [["default"], ["session"]]` (and also removes its
     `release = false` exclusion from root `snek.toml` `[release]` if
     [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)
     or `replace-release-plz-with-snek-release.md` has landed).
   - Adds `[↗](https://crates.io/crates/kodecs-webrtc "crates.io")` to the
     `kodecs-webrtc` row at `README.md:106` and updates
     `site/public/index.html:122` to link
     `https://crates.io/crates/kodecs-webrtc` with
     `<button class="add" type="button" data-copy="cargo add kodecs-webrtc">Copy cargo add</button>`.
   - Runs `just semver kodecs-webrtc`,
     `nix develop .#demo --command just site-test`, and
     `nix develop --command just ci`, and deletes this quest.

## Required

- [adopt-fail-closed-mir-freshness](/quest/m1/adopt-fail-closed-mir-freshness.md) - adds `/proofs/**` to `kodecs-webrtc/Cargo.toml` so the published `0.1.0` archive contains all proof files listed in `mir/sources.sha256`, and verifies SHA-256 freshness during `just/rattle.py release`

## Waiting

- Maintainer (action): publish `kodecs-webrtc 0.1.0` with materialized Rattle
  sources (`nix develop --command python3 just/rattle.py release cargo publish --locked -p kodecs-webrtc`),
  push git tag `kodecs-webrtc-v0.1.0` on that exact commit, and configure the
  crates.io Trusted Publisher (`moq-dev/kodecs`, workflow `release.yml`,
  environment `publish`); verify via `cargo info kodecs-webrtc` resolving
  `0.1.0` and `git ls-remote --tags origin kodecs-webrtc-v0.1.0`.

## Hosts

- linux - run `just rattle-package kodecs-webrtc`, `just semver kodecs-webrtc`, `just site-test`, and `just ci`.

## Related

- [wasm-exec-and-size-budgets-mp4-webrtc](/quest/m2/wasm-exec-and-size-budgets-mp4-webrtc.md) - adds executed Node WASM parity and size budgets for `kodecs-webrtc`
- [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md) - if it lands first, also remove `kodecs-webrtc`'s `release = false` exclusion from root `snek.toml` `[release]`
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - if it lands first, remove `release = false` from root `snek.toml` instead of `.release-plz.toml`
