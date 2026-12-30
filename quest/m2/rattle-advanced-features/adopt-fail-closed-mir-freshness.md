# [S] Adopt snek fail-closed MIR and materialized-Rust freshness checks

## Goal

Adopt `kixel-ai/snek#691`'s fail-closed MIR and materialized-Rust freshness
checks across `.gitattributes`, `quest.toml`, `just/rattle.py`, all 13
published Rattle crates' `Cargo.toml` `include` lists and `build.rs` guards,
and negative freshness tests once `kixel-ai/snek#691` ships in a pinned `snek`
release.

Non-goals: bumping the `snek` pin itself (owned by
[bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) or a
subsequent pin bump); duplicating hand-written SHA-256 hashers across all 13
`build.rs` scripts or publishing a shared build-helper crate to crates.io (full
SHA-256 verification of `manifest.sha256` and `mir/sources.sha256` runs once in
`just/rattle.py` with Python's stdlib `hashlib`, while Cargo already checksums
registry `.crate` tarballs and `snek rs emit` checks Git builds); or modifying
`snek` upstream.

## Plan

Decided 2026-12-30 (afk, `/quest-afk`):

- ✅ Keep `#879` as its own `[S]` quest, because `kixel-ai/snek#691` is still
  open and updating all 13 `build.rs` guards plus negative tests lands
  independently of the pin bump (rejected: folding `#879` into
  [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md),
  which would block that bump or close `#879` early).

1. **Root `.gitattributes`, `quest.toml`, and `just/rattle.py:workspace()`**:
   - After `* text=auto eol=lf` (`.gitattributes:1`), add `rattle/** -text`
     only — do not add `-text` rules for top-level `kodecs-*/**` paths, because
     `.gitattributes:1` already enforces `eol=lf` on checkout and normalizes
     CRLF to LF on commit (turning off `text` on `kodecs-*/**` would let a
     Windows editor commit CRLF bytes and break source hashes).
   - Stage `.gitattributes` into `just/rattle.py:workspace()`'s temporary Git
     tree (`just/rattle.py:213-215`, alongside
     `reflink_copy(Path("snek.toml"), root / "snek.toml")`) because
     `snek prove --write` runs `git check-attr text` on `rattle/**` inside that
     temp repo (`snek/src/cmd/prove.rs:28-48`). Copying root `.gitattributes`
     (rather than hardcoding a string) fails closed if root `.gitattributes`
     ever drops `rattle/** -text`.
   - Add `.gitattributes` to `paths` for both `[tests.rattle]`
     (`quest.toml:50-58`) and `[tests.rattle-package]` (`quest.toml:65`) so a
     PR that edits only `.gitattributes` still triggers the Rattle gates.
2. **Published `Cargo.toml` `include` lists**:
   - Add `/mir/sources.sha256` to the 4 published Rattle crates that currently
     omit it:
     - `kodecs-h264/Cargo.toml:14-28`
     - `kodecs-opus/Cargo.toml:3-17`
     - `kodecs-rtmp/Cargo.toml:10-26`
     - `rattle/kodecs_h265/Cargo.toml:9-21` (or `kodecs-h265/Cargo.toml` if
       PR #894 lands first)
   - Add missing `/specs/**` and `/proofs/**` entries so each packaged `.crate`
     contains all of its own `.rt`/`.antt` files listed under its
     `rattle/<crate>/` prefix in `mir/sources.sha256` (matching
     `snek rs verify-package`'s archive contents check):
     - Missing both `/specs/**` and `/proofs/**`: `kodecs-flv/Cargo.toml`,
       `kodecs-rtsp/Cargo.toml`, `kodecs-webrtc/Cargo.toml`
     - Missing `/specs/**`: `kodecs-mp4/Cargo.toml`, `kodecs-mpegts/Cargo.toml`,
       `rattle/kodecs_yuv/Cargo.toml` (or `kodecs-yuv/Cargo.toml` after PR #894)
   - Preserve `mir/cases.txt` wherever packaged crate tests read it via
     `include_str!` (`kodecs-h264/src/decode/cases.rs:22`,
     `kodecs-opus/src/safe/test/range.rs:5`, `kodecs-rtmp/src/test.rs:9`,
     `rattle/kodecs_h265/src/tests.rs:14,67,169`, `kodecs-aac/src/fuzz.rs:154`,
     `kodecs-aec/src/test.rs:6`) — verify every crate's tests before narrowing
     any `/mir/**` glob.
3. **`just/rattle.py` centralized SHA-256 verification and scoped release env**:
   - In `just/rattle.py:materialize()` (`just/rattle.py:284-298`), assert
     `(generated / "manifest.sha256").is_file()` after `snek rs materialize`
     and include `crate / "mir/sources.sha256"` in the returned `files` list so
     `just/rattle.py:verify()` (`just/rattle.py:324-327`) verifies every
     packaged `.crate` ships both `mir/sources.sha256` and
     `src/generated/manifest.sha256` byte-for-byte.
   - Add one shared Python verifier (`hashlib.sha256`) in `just/rattle.py`,
     invoked on every materialized crate during both `just/rattle.py:verify()`
     (on each unpacked `.crate` before running `cargo test --offline`) and
     `action == "release"` (right after `materialize()`, before `release-plz`):
     - Verify `mir/rpkg.sha256` has both `rpkg.json` (matching
       `// snek-rpkg-sha256:` in `src/generated/lib.rs`) and `sources.sha256`
       (matching `sha256(mir/sources.sha256)`).
     - Verify `src/generated/manifest.sha256` lists the exact set of generated
       `.rs` files and `snek.toml` under `src/generated/` with matching SHA-256
       digests, and that `src/generated/snek.toml` matches `snek.toml`.
     - Parse `mir/sources.sha256`, strip only the crate's own staged
       `rattle/<crate_name>/` prefix, and verify the exact set and SHA-256 of
       that crate's own `.rt`/`.antt` files under `{src,specs,lemmas,proofs}/`
       in the unpacked `.crate` — explicitly skipping external/dependency and
       toolchain/metadata entries (`rattle/rbsp/**`, `rattle/interpret/**`,
       `rattle/mirtext/**`, `snek.toml`, `SNEK_*`, and `:` entries), which no
       crates.io archive ships.
   - In `action == "release"` (`just/rattle.py:517-535`, invoked by
     `just/nightly.just:164`), pass `SNEK_ALLOW_MATERIALIZED=1` narrowly in
     the `subprocess.call(args, env=...)` environment only when `materialize()`
     materialized crates (while `src/generated/` exists inside the `ExitStack`
     scope), never globally in workflows or dev shells.
4. **Lightweight fail-closed guards across all 13 published Rattle `build.rs` scripts**:
   - Keep `kodecs`'s `python just/rattle.py emit <crate>` Git-build invocation
     and crate-specific transforms (e.g., `kodecs-aac/build.rs:59-93` and
     `kodecs-aec/build.rs:65-85` `bytemuck::Zeroable`,
     `kodecs-h264/build.rs:76` `simd_runtime` if still present,
     `kodecs-mp4/build.rs:57-71` / `kodecs-aec/build.rs:86-89` /
     `kodecs-opus/build.rs:67-72` `pub use api::*;` stripping,
     `rattle/kodecs_yuv/build.rs:44-54` `isolate_lowest_one` patch if still
     present) — do not copy `snek/tests/consumer/build.rs`'s ~250-line
     pure-std SHA-256 verifier into 13 `build.rs` files.
   - Update all 13 published Rattle `build.rs` scripts (`kodecs-aac`,
     `kodecs-aec`, `kodecs-flv`, `kodecs-h264`, `kodecs-mp4`, `kodecs-mpegts`,
     `kodecs-opus`, `kodecs-rtmp`, `kodecs-rtsp`, `kodecs-srt`, `kodecs-webrtc`,
     `rattle/kodecs_h265`, `rattle/kodecs_yuv`) with lightweight zero-hasher
     guards:
     - Fix the 3 existing packaged-mode guard bugs so every crate gates
       strictly on `Cargo.toml.orig`: `kodecs-aac/build.rs:24` (currently
       checks `generated.exists()` instead of `Cargo.toml.orig`),
       `rattle/kodecs_h265/build.rs:24` (currently falls through to `emit` if
       `src/generated/lib.rs` is missing in an archive), and
       `rattle/kodecs_yuv/build.rs:22-25` (currently skips packaged validation
       altogether).
     - In packaged mode (`Cargo.toml.orig` present): assert
       `src/generated/lib.rs`, `src/generated/manifest.sha256`,
       `mir/rpkg.sha256`, and `mir/sources.sha256` exist, verify
       `// snek-rpkg-sha256:` matches `mir/rpkg.sha256`, and verify
       `snek.toml == src/generated/snek.toml`.
     - In a Git checkout (`!Cargo.toml.orig`): panic if `src/generated` exists
       unless `SNEK_ALLOW_MATERIALIZED=1` is set; otherwise run
       `python just/rattle.py emit <crate>` (where `snek#691`'s `snek rs emit`
       enforces full `mir/sources.sha256` and `mir/rpkg.sha256` freshness).
     - Emit `cargo::rerun-if-changed=mir/sources.sha256`,
       `cargo::rerun-if-changed=specs` (currently omitted in
       `kodecs-mp4/build.rs:18`, `kodecs-mpegts/build.rs:43`,
       `kodecs-rtsp/build.rs:71`), and
       `cargo::rerun-if-env-changed=SNEK_ALLOW_MATERIALIZED`. Do not watch
       `PATH` (every crate already watches root `snek.toml`, and watching
       `PATH` would retranslate every Rattle crate on every Nix dev-shell or
       IDE switch).
5. **Negative verification tests and CI**:
   - Add negative tests verifying each failure mode fails closed:
     - In `just/rattle.py`'s verifier: edited generated Rust under
       `src/generated/`, missing or tampered `src/generated/manifest.sha256`,
       tampered crate `.rt`/`.antt` against `mir/sources.sha256`, and a
       packaged crate missing `/mir/sources.sha256` (while verifying crates
       with `rattle/rbsp` dependencies like `kodecs-h264` and `kodecs-aac` pass
       cleanly when skipping external/toolchain entries).
     - In `build.rs`: stray `src/generated/` in a Git checkout without
       `SNEK_ALLOW_MATERIALIZED=1` fails closed, and missing
       `src/generated/manifest.sha256` or `mir/sources.sha256` in a packaged
       archive fails closed.
   - Run `nix develop --command just ci` and
     `nix develop --command just rattle-package` (verifying all 13 published
     crates build and test offline from unpacked `.crate` archives with `snek`
     blocked on `PATH`).

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and negative freshness tests.

## Waiting

- kixel-ai/snek: `kixel-ai/snek#691` merged and shipped in a `snek` release pinned in root `snek.toml`; verify with `gh pr view 691 -R kixel-ai/snek` and root `snek.toml`

## Closes

- [#879](https://github.com/moq-dev/kodecs/issues/879)

## Related

- [kixel-ai/snek#691](https://github.com/kixel-ai/snek/pull/691) - fail-closed MIR and materialized-Rust freshness checks
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - prerequisite or companion `snek` release bump
