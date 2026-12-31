# [S] Enforce Allows.antt, OOM-swallow, Miri, RefUnwindSafe, and /specs/** guards in just/invariants.py

## Goal

Convert six zero-exception invariants retired from `AGENTS.md` prose into
fail-closed mechanical checks in `just/invariants.py` (with unit tests in
`just/invariants_test.py`), and ship `specs/Allows.antt` in the crates.io
tarballs of all six certified Rattle crates currently omitting `/specs/**` from
`Cargo.toml` `include`:

1. **`specs/Allows.antt` non-weakening**: reject any allowance outside
   `no_more` and `fallible_allocations` (banning bare infallible `allocations`
   and system allowances across all 13 certified Rattle crates with zero
   allowlist), and lock pure zero-allocation crates (`kodecs-aac`, `kodecs-aec`,
   `kodecs-flv`, `kodecs-yuv`) so they cannot regress to `fallible_allocations`.
2. **No discarded fallible allocations in production `.rt`**: reject
   `let _ = ...try_(push|reserve|reserve_exact|extend|extend_from_slice|append|clone|with_capacity)`
   in `.rt` sources outside test-only `cases.rt` files.
3. **Packaged `/specs/**` tarballs**: require any crate with `specs/Allows.antt`
   and an explicit `Cargo.toml` `include` list to include `/specs/**`, and add
   `"/specs/**"` to `kodecs-flv`, `kodecs-mp4`, `kodecs-mpegts`, `kodecs-rtsp`,
   `kodecs-webrtc`, and `kodecs-yuv`.
4. **Miri gate coverage in `quest.toml`**: require every Rattle crate to have a
   `[tests.miri-rattle-<name>]` gate task and every FFI crate to have a
   `[tests.miri-<name>]` gate task (with a shrinking `UNMIRI` allowlist for
   crates still lacking one, failing when an entry no longer needs exemption).
5. **`RefUnwindSafe` compile-check presence**: require every `kodecs-*` Rattle
   crate to contain a `RefUnwindSafe` test check (all 13 already pass; remove
   once `kixel-ai/snek#699` generates `RefUnwindSafe` automatically).
6. **`mir/` conflict-marker guard**: reject Git merge conflict markers
   (`<<<<<<<`, `=======`, `>>>>>>>`) in any `mir/` file during the fast
   OS-independent `just lint` phase.

Non-goals: expanding `just/invariants.py`'s `unsafe` scan outside `/src/` or
adding Android/Apple cross-checks (owned by
[ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md));
adding `specs/Allows.antt` to `kodecs-srt` (owned by
[srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md));
or adopting `snek#691` fail-closed MIR hash verification (owned by
[adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)).

## Plan

Decided 2026-12-31 (maintainer direction + `/quest-plan` context audit):

- ✅ Replace prose rules in `AGENTS.md` with mechanical `just/invariants.py`
  checks in a dedicated `[S]` `m1` quest rather than keeping prose or folding
  into `ci-platform-cross-checks-and-invariants.md` (which already owns
  cross-target CI, `quest.toml` packaging, `unsafe` path expansion, and FLV
  fuzz replay) (rejected: leaving `Allows.antt`, `RefUnwindSafe`, and Miri
  coverage as `AGENTS.md` prose; overloading `ci-platform-cross-checks-and-invariants.md`).

1. **Add the six mechanical checks to `just/invariants.py` (with regression
   tests in `just/invariants_test.py`)**:
   - **`Allows.antt` guard**: strip `--` comments and inspect every
     `*/specs/Allows.antt` file. Reject bare `\ballocations\b` or any allowance
     identifier outside `{no_more, fallible_allocations}` in the `allowances`
     list. Maintain a `ZERO_ALLOC` set (`kodecs-aac`, `kodecs-aec`,
     `kodecs-flv`, `kodecs-yuv`) whose `specs/Allows.antt` may only use
     `no_more`, and a `ROOT_NO_MORE` set (`kodecs-opus`, `rattle/rbsp`) whose
     crate-root `""` entry must stay `no_more` (failing if weakened to
     `fallible_allocations`).
   - **Production `.rt` OOM-swallow guard**: strip `//` and `/* ... */`
     comments (reusing `mask()` or a small `.rt` comment stripper) and reject
     `let\s+_\s*=.*\btry_(?:push|reserve|reserve_exact|extend|extend_from_slice|append|clone|with_capacity)\b`
     in `.rt` files whose basename is not `cases.rt`.
   - **`/specs/**` tarball guard**: for every `kodecs-*/snek.toml` crate that
     has `specs/Allows.antt` and declares `package.include` in `Cargo.toml`,
     require an entry covering `specs/` (e.g. `"/specs/**"`).
   - **`quest.toml` Miri coverage guard**: require `[tests.miri-rattle-<short>]`
     for every Rattle crate (`kodecs-<short>/snek.toml` plus `rattle/rbsp` ->
     `miri-rattle-rbsp`) and `[tests.miri-<short>]` for every FFI driver crate
     matched by `FFI` (excluding `*-harness` and `*-reference`), with a
     shrinking `UNMIRI` allowlist that fails if an exempt crate now has its
     Miri gate (on current `main`: `kodecs-mediafoundation`,
     `kodecs-videotoolbox`, `kodecs-vkvideo`; drop any whose Miri gate has
     already landed before this quest starts).
   - **`RefUnwindSafe` test check**: for every `kodecs-*/snek.toml` crate,
     require `RefUnwindSafe` in at least one test file or `#[cfg(test)]` block
     so public `mir2rs` wrappers cannot silently drop their compile-time
     unwind-safety assertion before `kixel-ai/snek#699`.
   - **`mir/` conflict-marker guard**: scan every tracked/untracked file under
     `*/mir/` for lines starting with `<<<<<<< `, `=======`, or `>>>>>>> `.
   - Add positive and negative unit tests for each check in
     `just/invariants_test.py` (following the existing temp-repo test pattern).
2. **Add `"/specs/**"` to the six missing `Cargo.toml` `include` lists**:
   - Update `package.include` in `kodecs-flv/Cargo.toml`,
     `kodecs-mp4/Cargo.toml`, `kodecs-mpegts/Cargo.toml`,
     `kodecs-rtsp/Cargo.toml`, `kodecs-webrtc/Cargo.toml`, and
     `kodecs-yuv/Cargo.toml` to include `"/specs/**"` (matching `kodecs-aac`,
     `kodecs-aec`, `kodecs-h264`, `kodecs-h265`, `kodecs-opus`, `kodecs-rtmp`,
     and `kodecs-srt`).
3. **Verification**:
   - Run `python3 -B just/invariants_test.py` and `nix develop --command just lint`.
   - Run `nix develop --command just rattle-package kodecs-flv kodecs-mp4 kodecs-mpegts kodecs-rtsp kodecs-webrtc kodecs-yuv`
     and confirm each packaged `.crate` archive contains `specs/Allows.antt`.
   - Run `nix develop --command just ci` on Linux.

## Hosts

- linux - run `just lint`, `just rattle-package`, and `just ci`.

## Related

- [ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md) - sibling `m1` CI and `just/invariants.py` `unsafe`-scan quest
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - upstream `snek#691` fail-closed MIR hash verification
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - tracks `kixel-ai/snek#699` automatic `RefUnwindSafe` on opaque `mir2rs` handles
- [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md) - remaining `UNCERTIFIED` crate awaiting `specs/Allows.antt`
