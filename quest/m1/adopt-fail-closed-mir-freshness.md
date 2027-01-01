# [S] Adopt snek fail-closed MIR and materialized-Rust freshness checks

## Goal

Adopt `kixel-ai/snek#691`'s fail-closed MIR and materialized-Rust freshness
checks across `Cargo.toml` `include` lists, `just/rattle.py`, all 13 published
Rattle crates' `build.rs` guards, and negative freshness tests on top of
pinned `snek-v0.3.0` (`#996`, which ships `kixel-ai/snek#691`), while verifying
and retaining the `.gitattributes`, `just/rattle.py:workspace()`, and
`quest.toml` baseline landed by `#996`.

Non-goals: bumping the `snek` pin (already on `snek-v0.3.0` from `#996`);
duplicating hand-written SHA-256 hashers across all 13 `build.rs` scripts or
publishing a shared build-helper crate to crates.io (full SHA-256 verification
of `manifest.sha256` and `mir/sources.sha256` runs once in `just/rattle.py`
with Python's stdlib `hashlib`, while Cargo already checksums registry `.crate`
tarballs and `snek rs emit` checks Git builds); or modifying `snek` upstream.

## Plan

Decided 2026-12-30 (afk, `/quest-afk`):

- ✅ Keep `#879` as its own `[S]` quest rather than folding it into
  bump-snek-v0-3-0,
  so updating all 13 `build.rs` guards plus centralized SHA-256 verification
  and negative tests lands cleanly after the pin bump.

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#980](https://github.com/moq-dev/kodecs/issues/980)):

- ✅ Replace the satisfied `## Waiting` on `kixel-ai/snek#691` (shipped in
  `snek-v0.3.0`) with `## Required` on
  bump-snek-v0-3-0,
  which lands the minimal `.gitattributes`, `workspace()` copy, and
  `quest.toml` triggers needed by `snek-v0.3.0` (rejected: folding `#879` into
  `bump-snek-v0-3-0.md`, which bloats the pin bump).

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Pull from `m2/rattle-advanced-features/` to `m1`: unblocked now that
  `#996` (`snek-v0.3.0`) landed, fixes three live packaged-mode `build.rs`
  guard bugs (`kodecs-aac`, `kodecs-h265`, `kodecs-yuv`) and missing
  `/mir/sources.sha256` & `/proofs/**` tarball entries, and unblocks
  `bump-snek-v0-4-0-multi-root.md` and `replace-release-plz-with-snek-release.md`.

1. **Verify and retain root `.gitattributes`, `quest.toml`, and `just/rattle.py:workspace()`**:
   - `#996` (`snek-v0.3.0`) landed the minimal `.gitattributes` rule
     (`rattle/** -text` after `* text=auto eol=lf` at `.gitattributes:1`), the
     `.gitattributes` copy in `just/rattle.py:workspace()` (`just/rattle.py:282`,
     beside `reflink_copy(Path("snek.toml"), root / "snek.toml")`), and the
     `.gitattributes` entries in `quest.toml` (`[tests.rattle]` `paths` at
     `quest.toml:48-61` and `[tests.rattle-package]` `inputs` at
     `quest.toml:75`). Verify and retain all three here rather than
     duplicating or weakening them (do not add blanket `kodecs-*/** -text`,
     which would let a Windows editor commit CRLF bytes into Rust sources;
     multi-root targeted rules belong to
     [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)).
2. **Published `Cargo.toml` `include` lists**:
   - Add `/mir/sources.sha256` to the 4 published Rattle crates that currently
     omit it:
     - `kodecs-h264/Cargo.toml`
     - `kodecs-opus/Cargo.toml`
     - `kodecs-rtmp/Cargo.toml`
     - `kodecs-h265/Cargo.toml`
   - Add missing `/proofs/**` entries so each packaged `.crate` contains all
     of its own `.rt`/`.antt` files listed under its `rattle/<crate>/` prefix
     in `mir/sources.sha256` (matching `snek rs verify-package`'s archive
     contents check):
     - `kodecs-flv/Cargo.toml`, `kodecs-rtsp/Cargo.toml`, and
       `kodecs-webrtc/Cargo.toml` (all 13 published Rattle crates already
       include `/specs/**`; verify before narrowing any glob).
   - Preserve `mir/cases.txt` wherever packaged crate tests read it via
     `include_str!` (`kodecs-h264/src/decode/cases.rs:22`,
     `kodecs-opus/src/safe/test/range.rs:5`, `kodecs-rtmp/src/test.rs:9`,
     `kodecs-h265/src/tests.rs:14,67,169`, `kodecs-aac/src/fuzz.rs:154`,
     `kodecs-aec/src/test.rs:6`) — verify every crate's tests before narrowing
     any `/mir/**` glob.
3. **`just/rattle.py` centralized SHA-256 verification and scoped release env**:
   - In `just/rattle.py:materialize()` (`just/rattle.py:364-398`), assert
     `(generated / "manifest.sha256").is_file()` after `snek rs materialize`
     and include `crate / "mir/sources.sha256"` in the returned `files` list so
     `just/rattle.py:verify()` (`just/rattle.py:423-426`) verifies every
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
   - In `action == "release"` (`just/rattle.py:632-650`, invoked by
     `just/nightly.just:118`), pass `SNEK_ALLOW_MATERIALIZED=1` narrowly in
     the `subprocess.call(args, env=...)` environment only when `materialize()`
     materialized crates (while `src/generated/` exists inside the `ExitStack`
     scope), never globally in workflows or dev shells.
4. **Lightweight fail-closed guards across all 13 published Rattle `build.rs` scripts**:
   - Keep `kodecs`'s `python just/rattle.py emit <crate>` Git-build invocation
     and crate-specific transforms (e.g., `kodecs-aac/build.rs:98` and
     `kodecs-aec/build.rs:88` `bytemuck::Zeroable`,
     `kodecs-h264/build.rs:77` `simd_runtime` if still present,
     `kodecs-mp4/build.rs:61` / `kodecs-aec/build.rs:97` /
     `kodecs-opus/build.rs:71` `pub use api::*;` stripping,
     `kodecs-yuv/build.rs:52` `isolate_lowest_one` patch if still present) — do
     not copy `snek/tests/consumer/build.rs`'s ~250-line pure-std SHA-256
     verifier into 13 `build.rs` files.
   - Update all 13 published Rattle `build.rs` scripts (`kodecs-aac`,
     `kodecs-aec`, `kodecs-flv`, `kodecs-h264`, `kodecs-mp4`, `kodecs-mpegts`,
     `kodecs-opus`, `kodecs-rtmp`, `kodecs-rtsp`, `kodecs-srt`, `kodecs-webrtc`,
     `kodecs-h265`, `kodecs-yuv`) with lightweight zero-hasher guards:
     - Fix the 3 existing packaged-mode guard bugs so every crate gates
       strictly on `Cargo.toml.orig`: `kodecs-aac/build.rs:24` (currently
       checks `generated.exists()` instead of `Cargo.toml.orig`),
       `kodecs-h265/build.rs:25` (currently falls through to `emit` if
       `src/generated/lib.rs` is missing in an archive), and
       `kodecs-yuv/build.rs:23-24` (currently skips packaged validation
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
       `kodecs-mp4/build.rs:19`, `kodecs-mpegts/build.rs:44`, and
       `kodecs-rtsp/build.rs:72`), and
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

## Closes

- [#879](https://github.com/moq-dev/kodecs/issues/879)

## Related

- [kixel-ai/snek#691](https://github.com/kixel-ai/snek/pull/691) - fail-closed MIR and materialized-Rust freshness checks (in `snek-v0.3.0`)
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - later `snek-v0.4.0` multi-root migration (requires this quest and updates `mir/sources.sha256` prefix stripping from `rattle/<crate_name>/` to `<crate_dir>/`)
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - adds `/proofs/**` to `kodecs-flv`/`kodecs-rtsp`/`kodecs-webrtc` and enforces `/proofs/**` packaging in `just/invariants.py`
