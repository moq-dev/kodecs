# [S] Swap zip for rawzip + flate2 and trim kodecs-mpegts and kodecs-opus-harness dependencies

## Goal

Replace `zip 9.10.1` in `kodecs-h264-harness` with `rawzip` + `flate2` (`zlib-rs`), delete `bitstream-io`, `crc`, and `tracing-test` from `kodecs-mpegts`, trim `kodecs-mpegts`'s `proptest` defaults, and delete `tempfile` from `kodecs-opus-harness`—eradicating (with `srt-and-rtmp-deps`) `rustix`, `windows-sys v0.61.2`, all 12 ghost-resolved `Cargo.lock` entries, and all 3 non-`rind` `syn v2` paths (so `syn v2` leaves `Cargo.lock` completely once `/quest/m2/kodecs-rtmp-drop-fp9-handshake.md` drops `rind`).

Non-goals: changing ITU H.264 conformance coverage, MPEG-TS wire/API behavior, or Opus RFC 8251 vector checks.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` dependency audit):

- ✅ Swap `zip 9.10.1` in `kodecs-h264-harness` for `rawzip` (0 deps, `#![forbid(unsafe_code)]`) + `flate2` (`default-features = false, features = ["zlib-rs"]`) (rejected: hand-rolling an ~80-line read-only ZIP EOCD/CD reader on top of `flate2`; keeping `zip` with only `deflate-flate2-zlib-rs`, which retains `zeroize_derive` / `syn v2`, `rustversion`, `nix`, and `windows-sys 0.101`).

Implementation:

1. **`kodecs-h264-harness` (`zip` -> `rawzip` + `flate2`)**:
   - Replace `zip = { version = "9.9.0", default-features = false, features = ["deflate"] }` in `kodecs-h264-harness/Cargo.toml:16` with latest `rawzip` and `flate2 = { version = "1", default-features = false, features = ["zlib-rs"] }`. In workspace `Cargo.toml:65-74`, keep `zlib-rs.opt-level = 3` and replace `crc32fast.opt-level = 3` with `rawzip.opt-level = 3` (`crc32fast` drops with `zip` and CRC-32 verification over >1 GiB of conformance data moves into `rawzip`).
   - Update `kodecs-h264-harness/src/conformance.rs` (`Archive::entry`) to open the archive with `rawzip::ZipArchive::from_file`, find `name` via the central directory, inflate Deflate entries through `flate2::read::DeflateDecoder` (passing Store entries through directly), and verify CRC-32 and uncompressed size with `rawzip`'s verifying reader; update `Error::Zip` in `kodecs-h264-harness/src/error.rs` accordingly (`publish = false` crate).
   - Confirm `zip`, `zopfli`, `crc32fast`, `simd-adler32`, `constant_time_eq`, `rustversion`, `zeroize_derive`, `typed-path`, `nix`, and `windows-sys v0.101.0` drop from `kodecs-h264-harness`.
2. **`kodecs-mpegts` cuts and trims**:
   - **Delete `bitstream-io`** (`kodecs-mpegts/Cargo.toml:20`): replace `explicit_layout`'s `BitReader` in `kodecs-mpegts/src/descriptor.rs:191-262` with a ~15-line MSB-first slice bit reader (drops `bitstream-io` and `no_std_io2` without coupling `descriptor.rs` to `kodecs-h264`).
   - **Delete `crc`** (`kodecs-mpegts/Cargo.toml:22`): replace `psi::CRC` (`kodecs-mpegts/src/psi.rs:20`) with a ~15-line `const` 256-entry `CRC_32_MPEG_2` lookup table (`0x04C11DB7`, init `0xFFFFFFFF`; drops `crc` and `crc-catalog`).
   - **Delete `tracing-test`** (`kodecs-mpegts/Cargo.toml:34`): replace the two `#[tracing_test::traced_test]` tests in `kodecs-mpegts/src/damage/test.rs` with a ~25-line local `tracing::Subscriber` via `tracing::subscriber::with_default` (drops 10 unique crates including `tracing-test-macro`, `tracing-subscriber`, `matchers`, `nu-ansi-term`, target `regex-automata`, and a `syn v2` pull).
   - **Trim `proptest`** (`kodecs-mpegts/Cargo.toml:31`): set `proptest = { version = "1.12.0", default-features = false, features = ["std"] }`.
3. **`kodecs-opus-harness` dev-dependency cut**:
   - **Delete `tempfile`** (`kodecs-opus-harness/Cargo.toml:26`): replace `tempfile::tempdir()` in `kodecs-opus-harness/tests/vectors.rs:11` with a ~15-line RAII `TempDir` creating a unique directory under `std::env::temp_dir()` (PID + atomic counter) and removing it on `Drop`.
   - Align `libloading = "0.9"` (`kodecs-opus-harness/Cargo.toml:18`).
4. **Verification**:
   - Run `nix develop --command just ci` (covering all 99 ITU conformance streams, `kodecs-mpegts` tests/benches, and `kodecs-opus-harness` RFC 8251 vectors) and `nix develop --command just semver`.
   - Report before/after `Cargo.lock` crate counts and `cargo tree -d` duplicates in PR `## Validation`.

## Related

- [Eliminate redundant work in H.264 conformance, H.264 rate-control, and VA-API tests](/quest/m1/h264-and-vaapi-test-speed.md) - also edits `kodecs-h264-harness` conformance tests
- [Cut kodecs-opus-harness test CPU and critical-path wall time](/quest/m1/opus-harness-test-speed.md) - also edits `kodecs-opus-harness/tests/vectors.rs`
